package dev.peanuts.build;

/** PnkNative on the JVM (packer/tests/test_android_pnknative.py), where no libpeanuts_pack.so is on the library path, as in a broken APK: an error, never quiet. Prints "ok" or throws */
public final class PnkNativeJvmTest {
    private static void check(boolean c, String what) { if (!c) throw new AssertionError(what); }

    public static void main(String[] args) {
        check(!PnkNative.load(), "no library: load() answers false");
        check(PnkNative.missing().startsWith("libpeanuts_pack.so is missing from this APK"), "and says which library");
        check(!PnkNative.isLoaded(), "and it is not marked loaded");
        check(PnkNative.version() == null, "no library: no version either");
        check(PnkNative.logLine().startsWith("[RED] rust: libpeanuts_pack.so is missing"), "the game's log gets a [RED] line");
        for (String json : new String[] {PnkNative.probeKit("a.pnk"), PnkNative.installKit("a.pnk", "d", false), PnkNative.compileProfile("r", "o"), PnkNative.diffKitImpact("a.pnk", "d")})
            check(json.startsWith("{\"ok\":false,\"code\":\"native_unavailable\",\"error\":\"libpeanuts_pack.so is missing") && json.endsWith("\"}"), "a kit call without the library answers its error as JSON: " + json);
        System.out.println("ok");
    }
}
