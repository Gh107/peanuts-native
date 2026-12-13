package dev.peanuts.app;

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
}
