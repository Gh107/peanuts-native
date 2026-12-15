package dev.peanuts.app;

import java.util.HashMap;
import java.util.Map;
import java.util.Objects;

/**
 * Multi-program GPU driver fallback resolution on the JVM (GpuDriver.resolveChoice and GpuDriver.resolveDriverName):
 * target explicit choice, card inheritance (custom driver and SYSTEM overriding global), global/recommended fallback
 * order, and 0 -> 1 -> 0 round-trip handling. Prints "ok" or throws.
 */
public final class GpuDriverFallbackJvmTest {
    private static final String CARD_0 = "01005EA01C0FC000";
    private static final String PROG_1 = "01005EA01C0FC001";
    private static final String PROG_2 = "01005EA01C0FC002";

    private static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    public static void main(String[] args) {
        Map<String, String> choices = new HashMap<>();
        Map<String, String> recommended = new HashMap<>();

        // 1. Target explicit wins over card (custom driver and explicit SYSTEM)
        choices.clear();
        recommended.clear();
        choices.put(CARD_0, "turnip_card");
        choices.put(PROG_1, "turnip_target");
        check("turnip_target".equals(GpuDriver.resolveChoice(PROG_1, CARD_0, choices::get, recommended::get)),
                "target explicit choice wins over card");
        check("turnip_target".equals(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, "turnip_global")),
                "target explicit driver wins over card and global");

        choices.put(PROG_1, GpuDriver.SYSTEM);
        check(GpuDriver.SYSTEM.equals(GpuDriver.resolveChoice(PROG_1, CARD_0, choices::get, recommended::get)),
                "target explicit SYSTEM wins over card");
        check(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, "turnip_global") == null,
                "target explicit SYSTEM resolves to system driver even with global custom driver");

        // 2. Target absent inherits card custom driver (Turnip) ahead of target/card recommendations and global
        choices.clear();
        recommended.clear();
        choices.put(CARD_0, "turnip_card");
        recommended.put(PROG_1, "turnip_rec_prog1");
        check("turnip_card".equals(GpuDriver.resolveChoice(PROG_1, CARD_0, choices::get, recommended::get)),
                "target absent inherits card custom driver");
        check("turnip_card".equals(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, "turnip_global")),
                "inherited card custom driver wins over global");

        // 3. Target absent inherits card SYSTEM (overriding global custom driver and target recommendation)
        choices.clear();
        recommended.clear();
        choices.put(CARD_0, GpuDriver.SYSTEM);
        recommended.put(PROG_1, "turnip_rec_prog1");
        check(GpuDriver.SYSTEM.equals(GpuDriver.resolveChoice(PROG_1, CARD_0, choices::get, recommended::get)),
                "target absent inherits card SYSTEM choice");
        check(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, "turnip_global") == null,
                "inherited card SYSTEM overrides global custom driver");

        // 4. Both absent uses recommended fallback order (target rec -> card rec), then global default
        choices.clear();
        recommended.clear();
        recommended.put(PROG_1, "turnip_rec_prog1");
        recommended.put(CARD_0, "turnip_rec_card0");
        check("turnip_rec_prog1".equals(GpuDriver.resolveChoice(PROG_1, CARD_0, choices::get, recommended::get)),
                "target recommended wins over card recommended when both choices absent");
        check("turnip_rec_prog1".equals(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, "turnip_global")),
                "target recommended resolves before global");

        recommended.remove(PROG_1);
        check("turnip_rec_card0".equals(GpuDriver.resolveChoice(PROG_1, CARD_0, choices::get, recommended::get)),
                "card recommended used when target has no choice or recommendation");
        check("turnip_rec_card0".equals(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, "turnip_global")),
                "card recommended resolves before global");

        recommended.clear();
        check(GpuDriver.resolveChoice(PROG_1, CARD_0, choices::get, recommended::get) == null,
                "both absent with no recommendation yields null choice");
        check("turnip_global".equals(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, "turnip_global")),
                "both absent falls back to global custom driver");
        check(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, null) == null,
                "both absent with null global falls back to system driver");
        check(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, GpuDriver.SYSTEM) == null,
                "both absent with system global falls back to system driver");

        // 5. 0 -> 1 -> 0 round-trip and 0 -> 1 -> 2 chain (fallbackTitleId == titleId ignored cleanly)
        choices.clear();
        recommended.clear();
        choices.put(CARD_0, "turnip_card");
        check("turnip_card".equals(GpuDriver.resolveDriverName(PROG_1, CARD_0, choices::get, recommended::get, null)),
                "0 -> 1 inherits card driver");
        check("turnip_card".equals(GpuDriver.resolveDriverName(PROG_2, CARD_0, choices::get, recommended::get, null)),
                "1 -> 2 keeps inheriting card driver");
        check("turnip_card".equals(GpuDriver.resolveDriverName(CARD_0, CARD_0, choices::get, recommended::get, null)),
                "1 -> 0 returns card driver when fallback equals target");

        // Equal fallback (case-insensitive) must be ignored rather than re-queried if target choice is absent
        choices.clear();
        recommended.clear();
        int[] calls = {0};
        String roundTrip = GpuDriver.resolveChoice(CARD_0, CARD_0.toLowerCase(java.util.Locale.ROOT), id -> {
            calls[0]++;
            return null;
        }, id -> {
            calls[0]++;
            return null;
        });
        check(roundTrip == null && calls[0] == 2,
                "case-insensitive equal fallback is ignored cleanly (calls=" + calls[0] + ")");
        check(Objects.equals("turnip_global", GpuDriver.resolveDriverName(CARD_0, "", choices::get, recommended::get, "turnip_global")),
                "empty fallback ignored cleanly");
        check(Objects.equals("turnip_global", GpuDriver.resolveDriverName(CARD_0, null, choices::get, recommended::get, "turnip_global")),
                "null fallback ignored cleanly");

        System.out.println("ok");
    }
}
