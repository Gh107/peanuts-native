// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// JniHost (run by tests/test_pack_jni_host.py): the app's PnkNative and importer.Native against the host build of libpeanuts_pack, through real JNI calls. Strings go both ways with a
// character outside the BMP (a folder name in, the same path back in the JSON), byte arrays (null and bytes) and a null string.
import dev.peanuts.app.Nup;
import dev.peanuts.build.PnkNative;
import dev.peanuts.importer.Native;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;

public final class JniHost {
    private static int fails;

    private static void check(boolean ok, String what) {
        if (!ok) {
            System.out.println("FAIL " + what);
            fails++;
        }
    }

    private static String json(String path) {
        return path.replace("\\", "\\\\");
    }

    /** dev.peanuts.importer.Native; `dumps`: what tests/native/import/dumps.c writes, or null */
    private static void importer(Path dir, Path dumps) throws Exception {
        String none = dir.resolve("none.nsp").toString(), game = "0100aaaa0000c000";
        check(Native.keys(null) == -1 && !Native.lastError().isEmpty(), "keys(null): " + Native.lastError());
        check(Native.keys(none) == -1 && Native.lastError().contains(none), "keys of a file that is not there: " + Native.lastError());
        check(Native.probe(none) == null, "probe of a file that is not there");
        check(Native.writeNup(dir.resolve("x.nup").toString(), null, game, -1, null, null) == -1, "writeNup without inputs");
        check(Native.readRomfsFile(null, "a", 10) == null, "readRomfsFile without a path");
        Native.setThreads(2);
        Native.cancel(false);
        if (dumps == null) return;

        String base = dumps.resolve("plain-base.nsp").toString(), update = dumps.resolve("plain-update.nsp").toString(), dlc = dumps.resolve("dlc1.nsp").toString();
        check(Native.keys(dumps.resolve("prod.keys").toString()) == 0, "keys: " + Native.lastError());
        String p = Native.probe(base);
        check(p != null && p.startsWith("[{") && p.contains("\"title_id\":\"" + game + "\"") && p.contains("\"kind\":0") && p.contains("\"programs\":1"), "probe: " + p);

        Path nup = dir.resolve("game.nup"), less = dir.resolve("less.nup");
        long[] last = new long[3];
        int rc = Native.writeNup(nup.toString(), new String[] {base, update, null, dlc}, game, -1, null, (step, done, total) -> {
            check(step != null && done >= last[0] && done <= total, "progress goes forward: " + step + " " + done + " of " + total);
            last[0] = done; last[1] = total; last[2]++;
        });
        check(rc == 0 && last[2] > 0 && last[0] == last[1] && Files.size(nup) > 0, "writeNup: " + rc + " " + Native.lastError());
        rc = Native.writeNup(less.toString(), new String[] {base, update, dlc}, game, 0, new String[] {"0100aaaa0000d001"}, (step, done, total) -> { throw new IllegalStateException("from the callback"); });
        check(rc == 0 && Files.size(less) < Files.size(nup), "writeNup without the update and the add-on, its progress throws: " + Native.lastError());
        Native.cancel(true);
        check(Native.writeNup(less.toString(), new String[] {base}, game, -1, null, null) == -1 && Native.lastError().contains("stopped"), "cancel: " + Native.lastError());
        Native.cancel(false);

        Path code = dir.resolve("exefs");
        check(Native.extractExefs(code.toString(), new String[] {base, update, dlc}, game, null) == 0 && Files.exists(code.resolve("nsp-direct.tsv")), "extractExefs: " + Native.lastError());
        String spec = "nsp:" + base + "|" + update, file = "data/data.arc";
        byte[] all = Native.readRomfsFile(spec, file, Integer.MAX_VALUE), part = Native.readRomfsFile(spec, file, 5);
        check(all != null && all.length > 5 && part != null && part.length == 5 && part[4] == all[4], "readRomfsFile: " + Native.lastError());
        check(Native.readRomfsFile(spec, "no/such", 5) == null && Native.lastError().equals(spec + ": no/such not found"), "a file the game lacks: " + Native.lastError());
        Thread t = new Thread(() -> check(Native.lastError().isEmpty(), "each thread has its own last error"));
        t.start();
        t.join();
    }

    public static void main(String[] args) throws Exception {
        System.load(args[0]);
        Path dir = Paths.get(args[1], "Pok\u00e9mon \ud83c\udf4c");
        Files.createDirectories(dir);
        Path out = dir.resolve("out \ud83c\udf4c");

        String v = PnkNative.nativeVersion();
        check(v != null && v.startsWith("peanuts-pack-rust/"), "nativeVersion: " + v);

        String split = PnkNative.nativeSplitShaders(dir.toString(), out.toString(), "dir");
        check(split != null && split.startsWith("{\"ok\":true"), "nativeSplitShaders: " + split);
        check(Files.isDirectory(out), "the output folder of a name outside the BMP");
        check(split != null && split.contains(json(out.resolve("shader_map.tsv").toString())), "the path back in the JSON: " + split);

        String none = PnkNative.nativeSetTrust(null, null, null, 0, 0);
        check(none != null && none.contains("\"ok\":true"), "nativeSetTrust without files: " + none);
        String junk = PnkNative.nativeSetTrust("not toml \u00e9".getBytes(StandardCharsets.UTF_8), null, null, 0, 0);
        check(junk != null && junk.contains("\"ok\":false") && junk.contains("not toml \u00e9"), "nativeSetTrust with bytes: " + junk);

        String install = PnkNative.nativeInstallKit(dir.resolve("none.pnk").toString(), dir.resolve("dest").toString(), true);
        check(install != null && install.contains("\"ok\":false") && install.contains(json(dir.resolve("none.pnk").toString())), "nativeInstallKit: " + install);

        String nul = PnkNative.nativeProbeKit(null);
        check(nul != null && nul.contains("\"code\":\"jni\""), "nativeProbeKit(null): " + nul);

        check(Nup.nxSize(0) == 0, "nxSize(0)");
        try {
            Nup.nxOpen(null);
            check(false, "nxOpen(null) should throw IOException");
        } catch (java.io.IOException expected) {
            // A null path must fail before JNI tries to read the string.
        }

        importer(dir, args.length > 2 ? Paths.get(args[2]) : null);

        System.out.println(fails == 0 ? "jni host: ok" : "jni host: " + fails + " failed");
        System.exit(fails == 0 ? 0 : 1);
    }
}
