// PEANUTS: a test of the fork's own classes (Peanuts Local: whether this device can join a room it found)
package dev.peanuts.local;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/** RoomCompat on the JVM (no argument; prints "ok" or throws) */
public final class RoomCompatJvmTest {
    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    private static final String MK8D = "0100152000022000", SWORD = "0100ABF008968000";
    private static final String B401 = "158c0c7399aabd7b", B400 = "2c336a9bcf79c304";   // games/0100152000022000/game.tsv: 4.0.1 and 4.0.0's main
    private static final String MODS = "00000000deadbeef";

    /** A beacon as the browser reads it */
    private static RoomTxt room(String v, String t, String b, String m) {
        Map<String, byte[]> w = new HashMap<>();
        String[] kv = {"v", v, "t", t, "b", b, "m", m, "n", "Lena", "c", "2/8", "p", "47600"};
        for (int i = 0; i < kv.length; i += 2) if (kv[i + 1] != null) w.put(kv[i], kv[i + 1].getBytes(StandardCharsets.UTF_8));
        RoomTxt r = RoomTxt.decode(w);
        if (r == null) throw new AssertionError("test beacon does not decode");
        return r;
    }

    public static void main(String[] args) {
        RoomCompat.Local here = new RoomCompat.Local(MK8D, B401, null, RoomTxt.NO_MODS, 0, true);

        // Each check alone
        eq(RoomCompat.of(room("1", MK8D, B401, RoomTxt.NO_MODS), here), RoomCompat.OK, "same game, build and mods");
        eq(RoomCompat.of(room("2", MK8D, null, null), here), RoomCompat.OTHER_PROTOCOL, "newer protocol");
        eq(RoomCompat.of(room("1", SWORD, B401, RoomTxt.NO_MODS), here), RoomCompat.OTHER_GAME, "another game");
        eq(RoomCompat.of(room("1", MK8D, B401, RoomTxt.NO_MODS), new RoomCompat.Local(MK8D, B401, null, RoomTxt.NO_MODS, 0, false)), RoomCompat.NOT_BUILT, "not built");
        eq(RoomCompat.of(room("1", MK8D, B401, RoomTxt.NO_MODS), new RoomCompat.Local(MK8D, null, null, RoomTxt.NO_MODS, 0, true)), RoomCompat.NOT_BUILT, "pack without a main build");
        eq(RoomCompat.of(room("1", MK8D, B400, RoomTxt.NO_MODS), here), RoomCompat.OTHER_VERSION, "4.0.0 host, 4.0.1 here");
        eq(RoomCompat.of(room("1", MK8D, "-", RoomTxt.NO_MODS), here), RoomCompat.OK, "a host without its build is no mismatch (the module skips it too)");
        eq(RoomCompat.of(room("1", MK8D, B401, MODS), here), RoomCompat.OTHER_MODS, "other mods");

        // Order: protocol, game, built, build, mods
        eq(RoomCompat.of(room("2", SWORD, null, null), new RoomCompat.Local(MK8D, null, null, null, 0, false)), RoomCompat.OTHER_PROTOCOL, "protocol first");
        eq(RoomCompat.of(room("1", SWORD, B400, MODS), new RoomCompat.Local(MK8D, null, null, null, 0, false)), RoomCompat.OTHER_GAME, "game before built");
        eq(RoomCompat.of(room("1", MK8D, B400, MODS), new RoomCompat.Local(MK8D, null, null, null, 0, false)), RoomCompat.NOT_BUILT, "built before build");
        eq(RoomCompat.of(room("1", MK8D, B400, MODS), here), RoomCompat.OTHER_VERSION, "build before mods");

        // The local side is normalized as the beacon is: title ID upper case, main's build to 16 digits, mods lower case, no mods = zeros
        RoomCompat.Local n = new RoomCompat.Local(MK8D.toLowerCase(), "158C0C7399AABD7BF83795C2EF3484C7", null, "00000000DEADBEEF", 0, true);
        eq(n.titleId, MK8D, "title upper case");
        eq(n.build, B401, "build cut and lower case");
        eq(n.mods, MODS, "mods lower case");
        eq(RoomCompat.of(room("1", MK8D, B401, MODS), n), RoomCompat.OK, "normalized match");
        eq(new RoomCompat.Local(MK8D, "158c0c73", null, null, 0, true).build, null, "a short build is not known");
        eq(new RoomCompat.Local(MK8D, B401, null, null, 0, true).mods, RoomTxt.NO_MODS, "no mods value");
        eq(new RoomCompat.Local(null, B401, null, null, 0, true).titleId, "", "no title ID");

        // main's build from the pack's rows, as dm_main_build() reaches the module: the build row, or the code mod's row when a mod replaced main
        List<String> pack = Arrays.asList("title_id\t0100152000022000", "version\tv1507328", "modules\tmain subsdk0 sdk",
                "build\tsdk=ba520906609c503227871a314a94fb5f", "build\tmain=158c0c7399aabd7bf83795c2ef3484c7", "build\tsubsdk0=d9de423efc1512328c3c05378c7cb031");
        eq(RoomCompat.Local.mainBuild(pack), B401, "main's build row");
        eq(RoomCompat.Local.mainBuild(Arrays.asList("build\tsdk=ba520906609c503227871a314a94fb5f", "mod_build\tmain=0123456789ABCDEF0123456789ABCDEF")),
                "0123456789abcdef", "a code mod's main");
        eq(RoomCompat.Local.mainBuild(Arrays.asList("title_id\t0100152000022000", "build\tsdk=ba520906609c503227871a314a94fb5f")), null, "no main row");
        eq(RoomCompat.Local.mainBuild(Arrays.asList("build\tmain=xyz")), null, "a main row that is no build ID");
        eq(RoomCompat.Local.mainBuild(Arrays.asList("note\tbuild\tmain=158c0c7399aabd7b")), null, "only a build row counts");

        // The display version from a pack: pack.tsv's version row in the pack's own game.tsv (made-up builds and versions, no game's own data)
        List<String> made = Arrays.asList("format\t3", "title_id\t0100000000010000", "version\t" + (5 << 16), "build\tmain=00112233445566778899aabbccddeeff");
        List<String> profile = Arrays.asList("name\tSome Game", "build\tv0\t1.0.0\tmain=ffeeddccbbaa99887766554433221100",
                "build\tv" + (4 << 16) + "\t1.4.0\tmain=0123456789abcdef0123456789abcdef", "build\tv" + (5 << 16) + "\t1.5.0\tmain=00112233445566778899aabbccddeeff",
                "build\tv" + (6 << 16) + "\tmain=fedcba9876543210fedcba9876543210");
        eq(RoomCompat.Local.display(made, profile), "1.5.0", "the pack's version row");
        eq(RoomCompat.Local.display(Arrays.asList("version\tv" + (4 << 16)), profile), "1.4.0", "a version row written with v");
        eq(RoomCompat.Local.display(Arrays.asList("version\t0"), profile), "1.0.0", "the base game");
        eq(RoomCompat.Local.display(Arrays.asList("version\t" + (6 << 16)), profile), null, "a build row without a display version");
        eq(RoomCompat.Local.display(Arrays.asList("version\t" + (7 << 16)), profile), null, "a version the profile does not list");
        eq(RoomCompat.Local.display(Arrays.asList("title_id\t0100000000010000"), profile), null, "no version row");
        eq(RoomCompat.Local.display(Arrays.asList("version\tnew"), profile), null, "a version row that is no number");
        eq(RoomCompat.Local.display(made, Arrays.asList("build\tv" + (5 << 16) + "\t1.5.0 beta\tmain=00")), null, "a display version that does not fit");
        RoomCompat.Local v = new RoomCompat.Local(MK8D, B401, "4.0.1", null, 2, true);
        eq(v.display, "4.0.1", "display kept");
        eq(v.modsOn, 2, "mods on kept");
        eq(new RoomCompat.Local(MK8D, B401, "4.0.1 beta", null, -1, true).display, null, "a display version that does not fit is not known");
        eq(new RoomCompat.Local(MK8D, B401, null, null, -1, true).modsOn, 0, "no negative count");
        System.out.println("ok");
    }
}
