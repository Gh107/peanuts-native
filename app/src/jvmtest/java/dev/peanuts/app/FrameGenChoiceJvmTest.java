// Frame generation's choice (FrameGenChoice) on the JVM (tests/test_frame_generation_choice.py): the lists, the host's switches, and the move from the older on / off
// switch; prints "ok <n>" or throws
package dev.peanuts.app;

import java.util.Arrays;
import java.util.HashMap;
import java.util.Map;
import java.util.TreeMap;

public final class FrameGenChoiceJvmTest {
    private static int n;

    private static void eq(Object want, Object got) {
        n++;
        if (!String.valueOf(want).equals(String.valueOf(got))) throw new AssertionError("\nwant: " + want + "\n got: " + got);
    }

    private static Map<String, Object> prefs(Object... kv) {
        Map<String, Object> m = new HashMap<>();
        for (int i = 0; i < kv.length; i += 2) m.put((String) kv[i], kv[i + 1]);
        return m;
    }

    private static int[] range(int from, int to) { return java.util.stream.IntStream.rangeClosed(from, to).toArray(); }
    private static int[] concat(int[] x, int[] y) { int[] o = Arrays.copyOf(x, x.length + y.length); System.arraycopy(y, 0, o, x.length, y.length); return o; }
    private static int[] ids31(int by) { return concat(range(255 + by, 256 + by), range(280 + by, 302 + by)); }

    private static int dll(int[] ids) throws java.io.IOException { return holds(pe(ids)); }
    private static int holds(byte[] file) throws java.io.IOException {
        java.io.File f = java.io.File.createTempFile("fgchoice", ".dll");
        try { java.nio.file.Files.write(f.toPath(), file); return LosslessDll.holds(f); } finally { if (!f.delete()) f.deleteOnExit(); }
    }

    /** A 64-bit DLL whose one section holds raw data resources with these IDs (their own directories are left out: only the IDs are read) */
    private static byte[] pe(int[] ids) {
        java.nio.ByteBuffer b = java.nio.ByteBuffer.allocate(0x400 + 40 + 8 * ids.length).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        b.putShort(0, (short) 0x5A4D).putInt(0x3C, 0x80).putInt(0x80, 0x4550).putShort(0x86, (short) 1).putShort(0x94, (short) 240);
        b.putShort(0x98, (short) 0x20B).putInt(0x98 + 112 + 16, 0x2000);
        int s = 0x98 + 240, size = 40 + 8 * ids.length;
        b.putInt(s + 8, size).putInt(s + 12, 0x2000).putInt(s + 16, size).putInt(s + 20, 0x400);
        b.putShort(0x400 + 14, (short) 1).putInt(0x400 + 16, 10).putInt(0x400 + 20, 0x80000000 | 24);
        b.putShort(0x400 + 24 + 14, (short) ids.length);
        for (int i = 0; i < ids.length; i++) b.putInt(0x400 + 40 + 8 * i, ids[i]);
        return b.array();
    }

    public static void main(String[] a) throws Exception {
        // ---- the lists: ZeroFG only in a build that has it ----
        int both = LosslessDll.LSFG31 | LosslessDll.LSFG4;
        eq("[0, 1, 3, 2]", Arrays.toString(FrameGenChoice.offered(true, both, 0)));
        eq("[0, 3, 2]", Arrays.toString(FrameGenChoice.offered(false, both, 0)));
        // of the LSFGs what the DLL holds, and the current choice whatever it holds
        eq("[0, 1, 2]", Arrays.toString(FrameGenChoice.offered(true, LosslessDll.LSFG31, 0)));
        eq("[0, 1, 3]", Arrays.toString(FrameGenChoice.offered(true, LosslessDll.LSFG4, 1)));
        eq("[0, 1]", Arrays.toString(FrameGenChoice.offered(true, 0, 0)));
        eq("[0, 1, 3, 2]", Arrays.toString(FrameGenChoice.offered(true, LosslessDll.LSFG31, FrameGenChoice.LSFG4)));
        int[] o = FrameGenChoice.offered(true, both, 0);
        eq("[Off, ZeroFG (built in), LSFG 4 (needs your Lossless.dll), LSFG 3.1 (needs your Lossless.dll)]", Arrays.toString(FrameGenChoice.labels(o)));
        eq(3, FrameGenChoice.index(FrameGenChoice.LSFG, o));
        eq(2, FrameGenChoice.index(FrameGenChoice.LSFG4, o));
        eq(0, FrameGenChoice.index(FrameGenChoice.ZEROFG, FrameGenChoice.offered(false, both, 0)));
        // a stored value as the build runs it
        eq(FrameGenChoice.ZEROFG, FrameGenChoice.valid(FrameGenChoice.ZEROFG, true));
        eq(FrameGenChoice.LSFG, FrameGenChoice.valid(FrameGenChoice.ZEROFG, false));
        eq(FrameGenChoice.LSFG4, FrameGenChoice.valid(FrameGenChoice.LSFG4, true));
        eq(FrameGenChoice.OFF, FrameGenChoice.valid(7, true));
        eq(FrameGenChoice.OFF, FrameGenChoice.valid(-1, true));

        // ---- the host's switches: Off is DM_LSFG=0; ZeroFG and LSFG each name their generator, so LSFG never falls back to ZeroFG ----
        eq("[DM_LSFG=0]", FrameGenChoice.env(FrameGenChoice.OFF));
        eq("[DM_LSFG=1, DM_FG_BACKEND=zerofg]", FrameGenChoice.env(FrameGenChoice.ZEROFG));
        eq("[DM_LSFG=1, DM_FG_BACKEND=lsfg]", FrameGenChoice.env(FrameGenChoice.LSFG));
        eq("[DM_LSFG=1, DM_FG_BACKEND=lsfg4]", FrameGenChoice.env(FrameGenChoice.LSFG4));
        eq(null, FrameGenChoice.backend(FrameGenChoice.OFF));
        eq("ZeroFG", FrameGenChoice.running("zerofg"));
        eq("LSFG", FrameGenChoice.running("lsfg"));
        eq("LSFG4", FrameGenChoice.running("lsfg4"));
        eq(null, FrameGenChoice.running(""));
        eq(null, FrameGenChoice.running(null));

        // ---- the stats page's pill names the generator the host runs ----
        eq("FG off", FrameGenChoice.pill(false, "zerofg", 0, 2));
        eq("ZeroFG 2×", FrameGenChoice.pill(true, "zerofg", 0, 2));
        eq("LSFG 3×", FrameGenChoice.pill(true, "lsfg", 0, 3));
        eq("LSFG4 2×", FrameGenChoice.pill(true, "lsfg4", 0, 2));
        eq("LSFG 60", FrameGenChoice.pill(true, "lsfg", 60, 2));
        eq("FG 2×", FrameGenChoice.pill(true, "", 0, 2));   // an older host, or none running yet
        eq("FG 90", FrameGenChoice.pill(true, null, 90, 2));

        // ---- the move from the older on / off switch ----
        Map<String, Object> old = prefs("lsfg", true, "lsfg@0100000000010000", false, "lsfg@01007EF00011E000", true, "lsfg_mult", 3, "lsfg_flow", 50, "ndsr_choice2", 4);
        eq("{fg_choice=2, fg_choice@0100000000010000=0, fg_choice@01007EF00011E000=2}", new TreeMap<>(FrameGenChoice.migrate(old, true, true)));   // with a DLL: LSFG
        eq("{fg_choice=1, fg_choice@0100000000010000=0, fg_choice@01007EF00011E000=1}", new TreeMap<>(FrameGenChoice.migrate(old, false, true)));  // without: ZeroFG
        eq("{fg_choice=2, fg_choice@0100000000010000=0, fg_choice@01007EF00011E000=2}", new TreeMap<>(FrameGenChoice.migrate(old, false, false))); // no ZeroFG built: LSFG, as it ran
        eq("[lsfg, lsfg@0100000000010000, lsfg@01007EF00011E000]", new java.util.TreeSet<>(FrameGenChoice.oldKeys(old)).toString());   // the settings stay
        eq("{}", FrameGenChoice.migrate(prefs("lsfg", false, "fg_choice", 1), true, true));   // a choice already made wins
        eq("{}", FrameGenChoice.migrate(prefs("lsfg_target", 60), true, true));   // nothing to move
        eq("{fg_choice=0}", FrameGenChoice.migrate(prefs("lsfg", false), true, true));   // off stays Off

        // ---- what a Lossless.dll holds, from files made here; the player's own when a path is given ----
        eq(both, dll(concat(ids31(0), range(401, 432))));
        eq(LosslessDll.LSFG31, dll(ids31(0)));
        eq(LosslessDll.LSFG31, dll(ids31(49)));   // Steam's branch lsfg-vk
        eq(LosslessDll.LSFG4, dll(range(401, 432)));
        eq(0, dll(range(401, 431)));
        eq(0, dll(new int[0]));
        eq(0, holds(new byte[0]));
        eq(0, holds("MZ and no more".getBytes(java.nio.charset.StandardCharsets.US_ASCII)));
        byte[] whole = pe(range(401, 432));
        for (int cut = 0; cut < whole.length; cut += 7) eq(0, holds(Arrays.copyOf(whole, cut)));
        java.util.Random random = new java.util.Random(1);
        for (int i = 0; i < 500; i++) {   // damaged tables: any answer, no exception
            byte[] bad = whole.clone();
            for (int k = 0; k < 4; k++) bad[random.nextInt(bad.length)] = (byte) random.nextInt(256);
            holds(bad);
        }
        // a file in a known folder never takes the place of the one the player picked
        java.io.File found = java.io.File.createTempFile("found", ".dll"), copy = java.io.File.createTempFile("copy", ".dll");
        java.nio.file.Files.write(found.toPath(), new byte[]{1, 2, 3});
        eq(true, LosslessDll.replaces(found, copy, false));
        eq(false, LosslessDll.replaces(found, copy, true));
        java.nio.file.Files.write(copy.toPath(), new byte[]{4, 5, 6});
        eq(true, copy.setLastModified(found.lastModified()));
        eq(false, LosslessDll.replaces(found, copy, false));   // copied from there before
        eq(true, copy.delete());
        eq(true, LosslessDll.replaces(found, copy, true));   // the picked copy is gone
        eq(true, found.delete());
        if (a.length > 0) eq(both, LosslessDll.holds(new java.io.File(a[0])));
        System.out.println("ok " + n);
    }
}
