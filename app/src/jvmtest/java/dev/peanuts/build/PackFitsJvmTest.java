package dev.peanuts.build;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.List;
import java.util.Set;

/**
 * PackFits on the JVM (tests/test_pack_fits.py runs it; one argument, a scratch folder; prints "ok" or throws): an answer read back with its stamp
 * (also by a new store over the same file: a new start), none with another stamp or none, forgotten, a damaged file or one without the header ignored and
 * written anew; the stamps (tree, game, file) change with a file's size, time, a new or a gone file, and not with nothing; a folder above the cap or a game
 * that is neither file nor folder gives none.
 */
public final class PackFitsJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static File write(File f, String s, long time) throws Exception {
        f.getParentFile().mkdirs();
        Files.write(f.toPath(), s.getBytes(StandardCharsets.UTF_8));
        f.setLastModified(time);
        return f;
    }

    private static String stamp(File pack, File game) {
        String p = PackFits.tree(pack, 3, 20000, Set.of()), g = PackFits.game(game);
        return p == null || g == null ? null : PackFits.digest(Arrays.asList("app 1", p, g));
    }

    public static void main(String[] a) throws Exception {
        File d = new File(a[0]);
        long t0 = 1_700_000_000_000L;
        File pack = new File(d, "packs/0100000000000000");
        write(new File(pack, "pack.tsv"), "title\t0100000000000000\n", t0);
        write(new File(pack, "main.android.key"), "k target=android\n", t0);
        File lib = write(new File(pack, "shaders/v-7/dmsh_vk.lib"), "library", t0);
        File game = write(new File(d, "games/Game.nup"), "nup bytes", t0);

        // the store: kept, read back, also by a new start; another stamp or none reads nothing
        File f = new File(d, "pack-fits.tsv");
        PackFits s = new PackFits(f);
        String st = stamp(pack, game);
        check(st != null && st.equals(stamp(pack, game)), "a stamp, the same twice");
        check(s.get(pack.getPath(), st) == null, "nothing kept yet");
        s.put(pack.getPath(), st, true);
        check(Boolean.TRUE.equals(s.get(pack.getPath(), st)), "kept");
        check(Boolean.TRUE.equals(new PackFits(f).get(pack.getPath(), st)), "read back by a new start");
        check(new PackFits(f).get(pack.getPath(), PackFits.digest(List.of("another"))) == null, "another stamp: not read");
        check(new PackFits(f).get(pack.getPath(), null) == null, "no stamp: not read");
        check(new PackFits(f).get(pack.getPath() + "x", st) == null, "another pack: not read");
        s.put(pack.getPath(), st, false);
        check(Boolean.FALSE.equals(new PackFits(f).get(pack.getPath(), st)), "a pack that does not fit is kept too");
        check(s.forget(pack.getPath()) && !s.forget(pack.getPath()), "forgotten once");
        check(new PackFits(f).get(pack.getPath(), st) == null, "forgotten for a new start too");

        // the pack's stamp follows its files: a shader library's size or time, a key file's time, a new file, a gone file
        s.put(pack.getPath(), st, true);
        write(lib, "library", t0 + 1000);
        String st2 = stamp(pack, game);
        check(!st.equals(st2) && s.get(pack.getPath(), st2) == null, "a library's new time: read again");
        write(lib, "library!", t0 + 1000);
        check(!st2.equals(stamp(pack, game)), "a library's new size: read again");
        write(lib, "library", t0);
        check(st.equals(stamp(pack, game)), "as before: the same stamp");
        File variant = write(new File(pack, "four3/main.android.key"), "v", t0);
        check(!st.equals(stamp(pack, game)), "a new file (a variant's key): read again");
        variant.delete();
        check(st.equals(stamp(pack, game)), "gone again");
        new File(pack, "main.android.key").delete();
        check(!st.equals(stamp(pack, game)), "a gone key file: read again");
        write(new File(pack, "main.android.key"), "k target=android\n", t0);

        // the game's: its size or time
        write(game, "nup bytes", t0 + 5000);
        check(!st.equals(stamp(pack, game)), "a game file imported again (new time): read again");
        write(game, "nup bytes", t0);
        check(st.equals(stamp(pack, game)), "the same game file again");
        // an .nsp with its update beside it: the update counts
        File nsp = write(new File(d, "nsp/Game.nsp"), "base", t0);
        String n1 = PackFits.game(nsp);
        File upd = write(new File(d, "nsp/Game [update].nsp"), "update", t0);
        String n2 = PackFits.game(nsp);
        check(n1 != null && !n1.equals(n2), "an update .nsp beside it: another stamp");
        write(upd, "update 2", t0);
        check(!n2.equals(PackFits.game(nsp)), "the update changed: another stamp");
        write(new File(d, "nsp/notes.txt"), "x", t0);
        write(upd, "update", t0);
        check(n2.equals(PackFits.game(nsp)), "another kind of file beside it does not count");
        // a dump folder: its exefs files count, its RomFS folder is not entered
        File dump = new File(d, "dump");
        write(new File(dump, "base/exefs/main"), "code", t0);
        write(new File(dump, "base/romfs/a.bin"), "data", t0);
        String f1 = PackFits.game(dump);
        write(new File(dump, "base/romfs/b.bin"), "data", t0);
        check(f1 != null && f1.equals(PackFits.game(dump)), "RomFS not entered");
        write(new File(dump, "base/exefs/main"), "code2", t0);
        check(!f1.equals(PackFits.game(dump)), "a dump's module changed: another stamp");
        // none: a game that is neither a file nor a folder (a picked document's stand-in path), a folder above the cap, no folder
        check(PackFits.game(new File(d, "picked/none.nup")) == null, "no game file: no stamp");
        check(PackFits.tree(new File(d, "none"), 3, 10, Set.of()) == null, "no folder: no stamp");
        for (int i = 0; i < 12; i++) write(new File(d, "many/f" + i), "x", t0);
        check(PackFits.tree(new File(d, "many"), 3, 10, Set.of()) == null && PackFits.tree(new File(d, "many"), 3, 12, Set.of()) != null, "above the cap: no stamp");
        check(PackFits.file(new File(d, "none")).equals("none"), "no file");

        // a damaged file, or one without the header: ignored, then written anew
        for (String bad : new String[] {PackFits.HEADER + "\nshort\n" + "ab".repeat(32) + "\t" + "cd".repeat(32) + "\t2\n\0\0", "# other\tformat 9\n", ""}) {
            Files.write(f.toPath(), bad.getBytes(StandardCharsets.ISO_8859_1));
            PackFits b = new PackFits(f);
            check(b.get(pack.getPath(), st) == null, "a damaged file keeps nothing");
            b.put(pack.getPath(), st, true);
            List<String> lines = Files.readAllLines(f.toPath());
            check(lines.get(0).equals(PackFits.HEADER) && lines.size() == 2, "written anew: " + lines);
            check(Boolean.TRUE.equals(new PackFits(f).get(pack.getPath(), st)), "and read back");
        }

        // bounded: the oldest go first
        PackFits big = new PackFits(new File(d, "big.tsv"));
        for (int i = 0; i < PackFits.MAX + 5; i++) big.put("/packs/" + i, st, true);
        check(Files.readAllLines(new File(d, "big.tsv").toPath()).size() == PackFits.MAX + 1, "at most MAX packs");
        check(new PackFits(new File(d, "big.tsv")).get("/packs/0", st) == null && new PackFits(new File(d, "big.tsv")).get("/packs/" + (PackFits.MAX + 4), st) != null, "the oldest went");
        System.out.println("ok");
    }
}
