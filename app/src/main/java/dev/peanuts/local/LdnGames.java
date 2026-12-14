package dev.peanuts.local;

import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;

/**
 * Which games get "Play together": every game whose main imports nn::ldn (the local wireless interface Pia and the other libraries use), read from the
 * built pack's main.patched.bin, the module image with its dynamic tables unchanged at 1:1 offsets (the same table packer/nso_syms.py dynsyms reads;
 * the scan of five packs: the design's measure/imports.md). What a game's profile says decides the rest, its game.tsv local_play row (games/README.md;
 * build.gradle localPlayOf, upstream's Profile.localPlay, read here by reflection as dev.peanuts.ui.Upstream reads the profile): "0" leaves out a game that
 * imports nn::ldn without local play, "tested" first marks it Tested (every other one "Not tested yet"), and the fields after it are the game's words for
 * its local play. Plain Java: LdnGamesJvmTest, which replaces {@link #profile}.
 */
public final class LdnGames {
    private LdnGames() {}

    /** Wired by NxApp at startup so standalone LdnGames JVM tests compile without Profile */
    private static volatile java.util.function.Function<String, String> appProfileLookup;

    public static void setAppProfileLookup(java.util.function.Function<String, String> lookup) { appProfileLookup = lookup; }

    /** A game's local_play value ("" without the row, or without a profile): Profile.of(titleId).localPlay. The JVM test puts its own table here */
    static java.util.function.Function<String, String> profile = LdnGames::localPlayOf;

    private static String localPlayOf(String titleId) {
        java.util.function.Function<String, String> f = appProfileLookup;
        if (f == null) return "";
        try {
            String v = f.apply(titleId);
            return v == null ? "" : v;
        } catch (Throwable t) { return ""; }
    }

    private static String value(String titleId) {
        if (titleId == null) return "";
        String v = profile.apply(titleId.toUpperCase(java.util.Locale.ROOT));
        return v == null ? "" : v.trim();
    }

    /**
     * How a game names its local play, for the steps the Play together pages show (the canvas' P2, P7, T3 and T4): {its short name, the mode, where the
     * player's name shows}, from the profile's local_play words ('|' between them); null for the general words ("open its local play")
     */
    public static String[] play(String titleId) {
        String v = value(titleId);
        if (v.equals("0")) return null;
        if (v.equals("tested") || v.startsWith("tested ")) v = v.substring("tested".length()).trim();
        if (v.isEmpty()) return null;
        String[] w = v.split("\\|", -1);
        for (int i = 0; i < w.length; i++) w[i] = w[i].trim();
        return w.length == 3 ? w : null;
    }

    /** Whether the game gets Play together: main imports nn::ldn and its profile's local_play is not "0". Reads the pack's main image (a few small reads) */
    public static boolean offered(String titleId, File packDir) throws IOException {
        if (titleId == null || packDir == null || value(titleId).equals("0")) return false;
        File main = new File(packDir, "main.patched.bin");
        return main.isFile() && importsLdn(main);
    }

    /** Whether the game was played together between two devices and found working: its profile's local_play starts with "tested" */
    public static boolean tested(String titleId) { String v = value(titleId); return v.equals("tested") || v.startsWith("tested "); }

    /** Whether the module image imports a function of nn::ldn: an undefined dynamic symbol whose name starts with _ZN2nn3ldn. IOException: not an image this reads */
    public static boolean importsLdn(File image) throws IOException {
        try (RandomAccessFile f = new RandomAccessFile(image, "r")) {
            long len = f.length();
            long mod0 = u32(read(f, 4, 4, len), 0);
            if (!"MOD0".equals(new String(read(f, mod0, 4, len).array(), StandardCharsets.ISO_8859_1))) throw new IOException("no MOD0 header");
            long dyn = mod0 + read(f, mod0 + 4, 4, len).getInt(0);
            long hash = -1, strtab = -1, symtab = -1, strsz = -1;
            for (int i = 0; i < 4096; i++) {   // first of each tag, as nso_syms.py takes it
                ByteBuffer e = read(f, dyn + i * 16L, 16, len);
                long tag = e.getLong(0), v = e.getLong(8);
                if (tag == 0) break;
                if (tag == 4 && hash < 0) hash = v;
                else if (tag == 5 && strtab < 0) strtab = v;
                else if (tag == 6 && symtab < 0) symtab = v;
                else if (tag == 10 && strsz < 0) strsz = v;
            }
            if (strtab < 0 || symtab < 0) throw new IOException("no dynamic symbol table");
            long n = hash >= 0 ? u32(read(f, hash + 4, 4, len), 0) : (strtab - symtab) / 24;
            if (strsz < 0) strsz = Math.min(len - strtab, 1 << 24);
            if (n < 0 || n > 1 << 20 || strsz > 1 << 26) throw new IOException("a dynamic table out of range");
            ByteBuffer syms = read(f, symtab, (int) n * 24, len), strs = read(f, strtab, (int) strsz, len);
            byte[] want = "_ZN2nn3ldn".getBytes(StandardCharsets.ISO_8859_1);
            for (int i = 1; i < n; i++) {
                long name = u32(syms, i * 24);
                int shndx = syms.getShort(i * 24 + 6) & 0xffff;
                if (shndx != 0 || name + want.length > strsz) continue;
                boolean match = true;
                for (int k = 0; k < want.length && match; k++) match = strs.get((int) name + k) == want[k];
                if (match) return true;
            }
            return false;
        }
    }

    private static long u32(ByteBuffer b, int at) { return b.getInt(at) & 0xffffffffL; }

    private static ByteBuffer read(RandomAccessFile f, long at, int n, long len) throws IOException {
        if (at < 0 || n < 0 || at + n > len) throw new IOException("past the end of the image");
        byte[] b = new byte[n];
        f.seek(at);
        f.readFully(b);
        return ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN);
    }
}
