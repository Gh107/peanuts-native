// Peanuts Native — Android JNI Bridge Declarations
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

package dev.peanuts.build;

/**
 * JNI bridge to the Rust `.pnk` / build engine (`libpeanuts_pack.so`).
 * Covers `.pnk` kit contracts, NSO rewriting, streaming archive extraction, and streaming shader splitting
 * without duplicating TOML/ZIP/archive/shader-split logic in Java.
 */
public final class PnkNative {
    private static volatile boolean loaded;
    private static volatile String missing = "libpeanuts_pack.so is not loaded";

    private PnkNative() {}

    /** Loads `libpeanuts_pack.so` once; false when the APK has none ({@link #missing} says why: the kit calls' error and the game's log line show it). */
    public static synchronized boolean load() {
        if (loaded) return true;
        try {
            System.loadLibrary("peanuts_pack");
            loaded = true;
            return true;
        } catch (UnsatisfiedLinkError e) {
            missing = "libpeanuts_pack.so is missing from this APK, which every build carries (peanuts-docs/development/rust.md): " + e.getMessage();
            return false;
        }
    }

    /** Why {@link #load} answered false */
    static String missing() {
        return missing;
    }

    public static boolean isLoaded() {
        return loaded;
    }

    public static native String nativeVersion();

    /**
     * A GPU's name as Android gives it and its driver, a VkDriverId (0: not known) and a text that names it, sorted as the kits' test reports are:
     * {"ok":true,"gpu":"Adreno 740","group":"adreno-7xx","driver":"turnip"}
     */
    public static native String nativeGpu(String name, int driverId, String driver);

    /**
     * Evaluates build capability for {@code inputPath}, optional {@code profileDir}, and optional
     * JSON object {@code envJson}, returning JSON matching {@code peanuts-pack can-build --json}.
     */
    public static native String nativeCanBuild(String inputPath, String profileDir, String envJson);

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

    /** True if the selected RomFS has an NRR or the scan could not rule one out. */
    public static native boolean nativeNupHasNrr(String path, String selector);

    /** Rewrites all selected modules from an `exefs/` directory or `.nup` (`path` or `path#selector`) natively in Rust (JSON). */
    public static native String nativeRewritePack(
            String dumpPath,
            String outPackDir,
            String gameDir,
            String sdkPatchesTsvPath,
            String modulesCsv,
            String variant);

    /** What a finished pack's module lacks that this version's rewriter does: a rule's name, "" for nothing, null when it cannot be told. */
    public static native String nativePackLacks(String packDir, String moduleName);

    /** Splits and deduplicates shaders from a directory, RomFS, PFS0/NSP, or NUP container (JSON). */
    public static native String nativeSplitShaders(String inputPath, String outDir, String mode);

    /** {@link #nativeSplitShaders} with the game profile's {@code game.tsv} (its shader groups, note and key skip); "" = no profile. */
    public static native String nativeSplitShadersProfile(String inputPath, String outDir, String mode, String gameTsv);

    /** Extracts a Switch archive (Yaz0, PFS0, RomFS, NUP, SARC) streamingly with path-traversal guards (JSON). */
    public static native String nativeExtractArchive(String archivePath, String outDir, String filter);

    /** Writes the unsigned .pnk of an older build kit unpacked in dir to out (OldKit): its title_id, name and version */
    public static native String nativePnkFromFolder(String dir, String out);

    /**
     * Verifies an Ed25519-signed `.pnk` feed manifest and diffs it against installed kits and engine epochs (JSON).
     * An empty `pubkeyHex` verifies against the trusted root and unscoped official delegated keys loaded via {@link #nativeSetTrust}.
     */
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

    /**
     * Loads the app's `.pnk` trust (bundled `root_keys.toml`, optional root-signed `delegations.toml` / `revocations.toml`) for
     * every later kit and feed call in this process. A document whose serial is below the given minimum is refused (JSON).
     */
    public static native String nativeSetTrust(
            byte[] rootKeys,
            byte[] delegations,
            byte[] revocations,
            long minDelegationsSerial,
            long minRevocationsSerial);

    public static String version() {
        if (!load()) return null;
        try {
            return nativeVersion();
        } catch (UnsatisfiedLinkError ignored) {
            return null;
        }
    }

    public static String gpu(String name, int driverId, String driver) {
        if (!load()) return unavailableJson();
        try {
            return nativeGpu(name, driverId, driver);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String canBuild(String inputPath, String profileDir, String envJson) {
        if (!load()) return unavailableJson();
        try {
            return nativeCanBuild(
                    inputPath == null ? "" : inputPath,
                    profileDir == null ? "" : profileDir,
                    envJson == null ? "" : envJson);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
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

    public static String pnkFromFolder(String dir, String out) {
        if (!load()) return unavailableJson();
        try {
            return nativePnkFromFolder(dir, out);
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

    /** {@link #nativePackLacks}, null also without the library */
    public static String packLacks(java.io.File packDir, String moduleName) {
        if (!load()) return null;
        try {
            return nativePackLacks(packDir.getPath(), moduleName);
        } catch (UnsatisfiedLinkError e) {
            return null;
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

    public static String splitShaders(String inputPath, String outDir, String mode, String gameTsv) {
        if (gameTsv == null || gameTsv.isEmpty()) return splitShaders(inputPath, outDir, mode);
        if (!load()) return unavailableJson();
        try {
            return nativeSplitShadersProfile(inputPath, outDir, mode == null ? "auto" : mode, gameTsv);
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
        if (feedJson == null || sigHex == null) {
            return "{\"ok\":false,\"error\":\"null feed argument\",\"signature_verified\":false,\"channel\":\"\",\"generated_at\":\"\",\"entries\":[]}";
        }
        if (!load()) return unavailableJson();
        try {
            return nativeVerifyAndFilterFeed(
                    feedJson,
                    sigHex,
                    pubkeyHex == null ? "" : pubkeyHex,
                    installedJson == null ? "[]" : installedJson);
        } catch (UnsatisfiedLinkError e) {
            return unavailableJson();
        }
    }

    public static String setTrust(
            byte[] rootKeys,
            byte[] delegations,
            byte[] revocations,
            long minDelegationsSerial,
            long minRevocationsSerial) {
        if (!load()) return unavailableJson();
        try {
            return nativeSetTrust(rootKeys, delegations, revocations, minDelegationsSerial, minRevocationsSerial);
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
        String why = missing.replace("\\", "\\\\").replace("\"", "\\\"").replaceAll("[\\x00-\\x1f]", " ");
        return "{\"ok\":false,\"code\":\"native_unavailable\",\"error\":\"" + why + "\"}";
    }

    /** One line for the game log naming the loaded Rust library, or [RED] when absent. */
    public static String logLine() {
        String version = version();
        return version == null ? "[RED] rust: " + missing : "rust: libpeanuts_pack.so " + version;
    }
}
