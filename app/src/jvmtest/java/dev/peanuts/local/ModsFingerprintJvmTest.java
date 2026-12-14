// PEANUTS: a test of the fork's own classes (Peanuts Local: the mods value, CONTRACT C6)
package dev.peanuts.local;

import dev.peanuts.mods.ModStore;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Collections;
import java.util.List;

/**
 * ModsFingerprint on the JVM (no argument; prints "ok" or throws). The expected values were computed once by an independent implementation of the canonical
 * form (Python: hashlib.sha256, FNV-1a 64 by hand) from the same files, so a change to the form shows here as a changed vector.
 */
public final class ModsFingerprintJvmTest {
    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    private static void put(File f, String text) throws IOException {
        f.getParentFile().mkdirs();
        Files.write(f.toPath(), text.getBytes(StandardCharsets.UTF_8));
    }

    private static void mod(File root, String folder, int order, boolean on, String kind) throws IOException {
        put(new File(root, folder + "/mod.json"), "{\n  \"name\": \"display name " + folder + "\",\n  \"version\": \"1\",\n  \"enabled\": " + on
                + ",\n  \"order\": " + order + ",\n  \"kind\": \"" + kind + "\"\n}\n");
    }

    private static final String CHEATS = "[Credits]\nby someone\n{Master}\n04000000 00001000 00000001\n[Infinite Coins]\n04000000 00002000 0000270F\n"
            + "[Moon Jump]\n80000010\n04000000 00003000 00000001\n20000000\n[Infinite Coins]\n0400000000004000 00000001\n";

    public static void main(String[] args) throws IOException {
        // FNV-1a 64 of the lines, each with '\n'
        eq(ModsFingerprint.value(Collections.emptyList()), "0000000000000000", "nothing active");
        eq(ModsFingerprint.value(List.of("a")), "089bdc07b544e7b2", "FNV-1a 64 of \"a\\n\"");

        File t = Files.createTempDirectory("pn-mods").toFile();
        try {
            File mods = new File(t, "game/mods");
            mod(mods, "Alpha", 0, true, ModStore.KIND_FILES);
            put(new File(mods, "Alpha/romfs/data/a.bin"), "alpha");
            put(new File(mods, "Alpha/romfs/common.txt"), "from A");
            mod(mods, "Beta copy (2)", 1, true, ModStore.KIND_FILES);
            put(new File(mods, "Beta copy (2)/romfs/common.txt"), "from B");   // Alpha's wins: first in priority order
            put(new File(mods, "Beta copy (2)/romfs/b/x.dat"), "beta");
            put(new File(mods, "Beta copy (2)/aoc/1/romfs/dlc.bin"), "dlc");
            mod(mods, "Off", 2, false, ModStore.KIND_FILES);
            put(new File(mods, "Off/romfs/c.txt"), "off");                     // switched off: nothing
            mod(mods, "Delta", 3, true, ModStore.KIND_CODE);
            put(new File(mods, "Delta/exefs/subsdk9"), "code");
            put(new File(mods, "Delta/exefs_patches/p/0123.ips"), "ips");
            put(new File(mods, "Delta/romfs/code.txt"), "code romfs");
            File cheats = new File(t, "cheats");
            put(new File(cheats, "0123456789ABCDEF.txt"), CHEATS);
            put(new File(cheats, "0123456789ABCDEF.enabled"), "infinite coins #2\r\nMoon Jump\n");   // keys without case, as the host compares them
            List<ModStore.Mod> all = ModStore.list(mods, "0100000000000000");
            ModsFingerprint.Hashes h = new ModsFingerprint.Hashes(new File(t, "cache/hashes.tsv"));

            // The canonical lines' kinds, then the vectors
            List<ModStore.Mod> withBuild = ModStore.contributing(all, true), without = ModStore.contributing(all, false);
            List<String> lines = ModsFingerprint.lines(withBuild, cheats, "fps60", h);
            eq(lines.size(), 11, "lines: 4 r, 1 a1, 2 x0, 3 k, 1 v");
            eq(lines.contains("v\tfps60\t-"), true, "the variant's line");
            eq(ModsFingerprint.value(lines), "cd7eb5d0b700cf32", "mods, the code mod's build, cheats and a variant");
            eq(ModsFingerprint.value(ModsFingerprint.lines(withBuild, cheats, null, h)), "ce2919349d78b794", "without the variant");
            eq(ModsFingerprint.value(ModsFingerprint.lines(withBuild, null, "", h)), "de249ee767c56ad3", "mods only");
            eq(ModsFingerprint.value(ModsFingerprint.lines(without, cheats, null, h)), "068f067d82182765", "the game's own pack: the code mod gives nothing");
            eq(ModsFingerprint.value(ModsFingerprint.lines(Collections.emptyList(), cheats, null, h)), "a87a8f55c5cc0596", "cheats only");
            eq(ModsFingerprint.value(ModsFingerprint.lines(Collections.emptyList(), null, "fps60", h)), "ac9a58eacb8b26ef", "an aspect or frame rate variant only");
            eq(ModsFingerprint.value(ModsFingerprint.lines(Collections.emptyList(), null, null, h)), "0000000000000000", "nothing");
            h.save();

            // Content, not names: the same mod under another folder and display name gives the same value
            if (!new File(mods, "Beta copy (2)").renameTo(new File(mods, "Beta"))) throw new AssertionError("rename");
            List<ModStore.Mod> renamed = ModStore.list(mods, "0100000000000000");
            ModsFingerprint.Hashes h2 = new ModsFingerprint.Hashes(new File(t, "cache/hashes.tsv"));
            eq(ModsFingerprint.value(ModsFingerprint.lines(ModStore.contributing(renamed, true), cheats, "fps60", h2)), "cd7eb5d0b700cf32", "renamed folder");

            // Priority changes what the game reads: Beta first, so its common.txt wins
            mod(mods, "Beta", 0, true, ModStore.KIND_FILES);
            mod(mods, "Alpha", 1, true, ModStore.KIND_FILES);
            eq(ModsFingerprint.value(ModsFingerprint.lines(ModStore.contributing(ModStore.list(mods, "0100000000000000"), false), null, null, h2)), "9b1cb28b4cbff307", "Beta first");

            // The cache: a kept hash is used for the same size and time; a changed file is read again
            File cache = new File(t, "cache/hashes.tsv");
            eq(cache.isFile(), true, "cache written");
            String kept = new String(Files.readAllBytes(cache.toPath()), StandardCharsets.UTF_8);
            eq(kept.contains(ModsFingerprint.sha256("alpha")), true, "cache holds alpha's hash");
            File a = new File(mods, "Alpha/romfs/data/a.bin");
            put(a, "alpha, version 2");
            eq(new ModsFingerprint.Hashes(cache).sha256(a), ModsFingerprint.sha256("alpha, version 2"), "changed file read again");
            put(cache, "damaged line\n" + a.getAbsolutePath() + "\t" + a.length() + "\t" + a.lastModified() + "\tnot-a-hash\n");
            eq(new ModsFingerprint.Hashes(cache).sha256(a), ModsFingerprint.sha256("alpha, version 2"), "damaged cache lines skipped");

            // Cheats: labels run nothing, a master always runs, duplicate names are "Name #2"
            List<String[]> e = ModsFingerprint.entries(CHEATS);
            eq(e.size(), 4, "entries with code");
            eq(e.get(0)[1], "Master", "master");
            eq(e.get(3)[1], "Infinite Coins #2", "duplicate key");
            eq(e.get(3)[2], "04000000 00004000 00000001", "a long token cut into words");

            // How many cheats the player turned on ("2 on" beside the mods): the enabled entries with code; masters and labels are not counted
            eq(ModsFingerprint.cheatsOn(cheats), 2, "Infinite Coins #2 and Moon Jump");
            eq(ModsFingerprint.cheatsOn(null), 0, "no cheats folder");
            eq(ModsFingerprint.cheatsOn(new File(t, "none")), 0, "a folder that is not there");
            put(new File(t, "plain/0123456789ABCDEF.txt"), CHEATS);
            eq(ModsFingerprint.cheatsOn(new File(t, "plain")), 0, "no .enabled: only the master runs, and it is not counted");
        } finally {
            delete(t);
        }
        System.out.println("ok");
    }

    private static void delete(File f) {
        File[] k = f.listFiles();
        if (k != null) for (File x : k) delete(x);
        f.delete();
    }
}
