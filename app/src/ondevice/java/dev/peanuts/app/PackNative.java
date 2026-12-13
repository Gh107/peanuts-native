package dev.peanuts.app;

import org.json.JSONObject;

/**
 * JNI bridge to the Rust Core v2 `.pnk` / build engine (`libpeanuts_pack.so`).
 * Covers the four Phase-2 kit contracts plus NSO rewriting without duplicating TOML/ZIP logic in Java.
 */
public final class PackNative {
    private static volatile boolean loaded;

    private PackNative() {}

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

    private static String unavailableJson() {
        return new JSONObject()
                .put("ok", false)
                .put("code", "native_unavailable")
                .put("error", "libpeanuts_pack.so is not loaded in this build")
                .toString();
    }
}
