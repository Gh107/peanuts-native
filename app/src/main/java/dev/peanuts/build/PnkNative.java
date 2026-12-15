// Peanuts Native — Android JNI Bridge Declarations
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

package dev.peanuts.build;

/**
 * JNI bridge to the Rust Core v2 `.pnk` / build engine (`libpeanuts_pack.so`).
 * Covers `.pnk` kit contracts, NSO rewriting, streaming archive extraction, and streaming shader splitting
 * without duplicating TOML/ZIP/archive/shader-split logic in Java.
 */
public final class PnkNative {
    private static volatile boolean loaded;

    private PnkNative() {}

    /** Loads `libpeanuts_pack.so` once; returns false cleanly on builds packaged without Rust native libs. */
    public static synchronized boolean load() {
        if (loaded) return true;
        try {
            System.loadLibrary("peanuts_pack");
            loaded = true;
            return true;
        } catch (UnsatisfiedLinkError ignored) {
            return false;
        }
    }

    public static boolean isLoaded() {
        return loaded;
    }

    public static native String nativeVersion();

    /** Probing & verification of a `.pnk` archive for the 3-tier capability sheet (JSON). */
    public static native String nativeProbeKit(String pnkPath);

    /** Verified unpack & tier-gated installation + on-device `profile.bin` compilation (JSON). */
    public static native String nativeInstallKit(String pnkPath, String destDir, boolean allowTier2);

    /** Compiles `profile/runtime.toml` into verified binary `profile.bin` (JSON). */
    public static native String nativeCompileProfile(String runtimeTomlPath, String outProfileBinPath);

    /** Computes minimal rebuild impact (`play_only`, `rebuild_shaders`, `rebuild_code`, etc.) against an installed pack (JSON). */
    public static native String nativeDiffKitImpact(String pnkPath, String currentPackDir);

    /** Rewrites one NSO/NRO executable module natively in Rust (JSON). */
    public static native String nativeRewriteNso(String nsoPath, String outDir, String moduleName, String target);

    /** Rewrites all selected modules from an `exefs/` directory or `.nup` (`path` or `path#selector`) natively in Rust (JSON). */
    public static native String nativeRewritePack(
            String dumpPath,
            String outPackDir,
            String gameDir,
            String sdkPatchesTsvPath,
            String modulesCsv,
            String variant);

    /** Splits and deduplicates shaders from a directory, RomFS, PFS0/NSP, or NUP container (JSON). */
    public static native String nativeSplitShaders(String inputPath, String outDir, String mode);

    /** Extracts a Switch archive (Yaz0, PFS0, RomFS, NUP, SARC) streamingly with path-traversal guards (JSON). */
    public static native String nativeExtractArchive(String archivePath, String outDir, String filter);

    /** Verifies an Ed25519-signed `.pnk` feed manifest and diffs it against installed kits and engine epochs (JSON). */
    public static native String nativeVerifyAndFilterFeed(
            String feedJson,
            String sigHex,
            String pubkeyHex,
            String installedJson);

    /** Plans a deterministic streaming overlay over a directory or Switch container without disk extraction (JSON). */
    public static native String nativePlanStreamingOverlay(
            String pnkPath,
            String inputPath,
            String specJson);

    public static String version() {
        if (!load()) return null;
        try {
            return nativeVersion();
        } catch (UnsatisfiedLinkError ignored) {
            return null;
        }
    }

    public static String probeKit(String pnkPath) {
        if (!load()) return unavailableJson();
        try {
            return nativeProbeKit(pnkPath);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String installKit(String pnkPath, String destDir, boolean allowTier2) {
        if (!load()) return unavailableJson();
        try {
            return nativeInstallKit(pnkPath, destDir, allowTier2);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String compileProfile(String runtimeTomlPath, String outProfileBinPath) {
        if (!load()) return unavailableJson();
        try {
            return nativeCompileProfile(runtimeTomlPath, outProfileBinPath);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String diffKitImpact(String pnkPath, String currentPackDir) {
        if (!load()) return unavailableJson();
        try {
            return nativeDiffKitImpact(pnkPath, currentPackDir);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String rewriteNso(String nsoPath, String outDir, String moduleName, String target) {
        if (!load()) return unavailableJson();
        try {
            return nativeRewriteNso(nsoPath, outDir, moduleName, target);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String rewritePack(
            String dumpPath,
            String outPackDir,
            String gameDir,
            String sdkPatchesTsvPath,
            String modulesCsv,
            String variant) {
        if (!load()) return unavailableJson();
        try {
            return nativeRewritePack(
                    dumpPath,
                    outPackDir,
                    gameDir,
                    sdkPatchesTsvPath == null ? "" : sdkPatchesTsvPath,
                    modulesCsv == null ? "" : modulesCsv,
                    variant == null ? "" : variant);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String splitShaders(String inputPath, String outDir, String mode) {
        if (!load()) return unavailableJson();
        try {
            return nativeSplitShaders(inputPath, outDir, mode == null ? "auto" : mode);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String extractArchive(String archivePath, String outDir, String filter) {
        if (!load()) return unavailableJson();
        try {
            return nativeExtractArchive(archivePath, outDir, filter == null ? "" : filter);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String verifyAndFilterFeed(
            String feedJson,
            String sigHex,
            String pubkeyHex,
            String installedJson) {
        if (feedJson == null || sigHex == null || pubkeyHex == null) {
            return "{\"ok\":false,\"error\":\"null feed argument\",\"signature_verified\":false,\"channel\":\"\",\"generated_at\":\"\",\"entries\":[]}";
        }
        if (!load()) return unavailableJson();
        try {
            return nativeVerifyAndFilterFeed(
                    feedJson,
                    sigHex,
                    pubkeyHex,
                    installedJson == null ? "[]" : installedJson);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String planStreamingOverlay(String pnkPath, String inputPath, String specJson) {
        if (!load()) return unavailableJson();
        try {
            return nativePlanStreamingOverlay(
                    pnkPath == null ? "" : pnkPath,
                    inputPath == null ? "" : inputPath,
                    specJson == null ? "" : specJson);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    private static String unavailableJson() {
        return "{\"ok\":false,\"code\":\"native_unavailable\",\"error\":\"libpeanuts_pack.so is not loaded in this build\"}";
    }
}
