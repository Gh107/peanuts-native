package dev.peanuts.build;

import java.io.File;
import java.nio.file.Files;
import java.util.List;

/** PnkFeed on the JVM (tests/test_pnk_feed.py): the cached feed and the JSON it hands the library, with a stand-in for the library. Prints "ok" or throws */
public final class PnkFeedJvmTest {
    public static void main(String[] args) throws Exception {
        File tmp = Files.createTempDirectory("pnk-feed-test").toFile();
        File cache = new File(tmp, "sub/feed.v1.json");
        String feedJson = "{\"version\":1,\"channel\":\"official\",\"generated_at\":\"2026-12-15T00:00:00Z\",\"kits\":[]}";
        PnkFeed.writeCachedFeed(cache, feedJson);
        String loaded = PnkFeed.readCachedFeed(cache);
        if (!feedJson.equals(loaded)) throw new AssertionError("cache mismatch");

        final String[] captured = new String[4];
        PnkFeed.Backend fake = new PnkFeed.Backend() {
            @Override
            public String verifyAndFilterFeed(String f, String s, String p, String inst) {
                captured[0] = f;
                captured[1] = inst;
                return "{\"ok\":true,\"signature_verified\":true}";
            }
            @Override
            public String planStreamingOverlay(String pnk, String in, String spec) {
                captured[2] = in;
                captured[3] = spec;
                return "{\"ok\":true,\"planned_files\":[]}";
            }
        };

        String r1 = PnkFeed.verifyAndFilterFeed(
                fake,
                feedJson,
                "00",
                "11",
                List.of(new PnkFeed.InstalledKitEntry("0123456789ABCDEF", "1.0.0", "abcd", 4)));
        if (!r1.contains("\"signature_verified\":true")) throw new AssertionError(r1);
        if (!captured[1].contains("0123456789ABCDEF") || !captured[1].contains("\"engine_baseline\":4")) {
            throw new AssertionError("installed json invalid: " + captured[1]);
        }

        String r2 = PnkFeed.planStreamingOverlay(
                fake,
                "/tmp/kit.pnk",
                "/tmp/game.nup",
                1048576L,
                List.of(new PnkFeed.OverlayTargetSpec("romfs/ui/msg.msbt", "replace", 4096L, 512L)));
        if (!r2.contains("\"ok\":true")) throw new AssertionError(r2);
        if (!captured[3].contains("romfs/ui/msg.msbt") || !captured[3].contains("\"max_entry_bytes\":1048576")) {
            throw new AssertionError("spec json invalid: " + captured[3]);
        }
        System.out.println("ok");
    }
}
