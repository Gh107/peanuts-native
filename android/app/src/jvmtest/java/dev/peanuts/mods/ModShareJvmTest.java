package dev.peanuts.mods;

import java.util.Arrays;
import java.util.Collections;
import java.util.List;

/** Add mod's rules (ModShare): what a shared file is, and which game a mod's zip is for. Prints "ok" (tests/test_mod_share.py) */
public final class ModShareJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static byte[] b(int... v) { byte[] out = new byte[v.length]; for (int i = 0; i < v.length; i++) out[i] = (byte) v[i]; return out; }

    public static void main(String[] args) {
        byte[] zip = b('P', 'K', 3, 4, 20, 0, 0, 0), empty = b('P', 'K', 5, 6, 0, 0, 0, 0), rar = b('R', 'a', 'r', '!', 0x1A, 7, 1, 0), sevenZip = b('7', 'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 4);
        check(ModShare.kind("mod.zip", "application/zip", zip) == ModShare.Kind.ZIP, "a zip");
        check(ModShare.kind("x", null, empty) == ModShare.Kind.ZIP, "an empty zip is a zip (the import says it holds no mod)");
        check(ModShare.kind("mod.zip", "application/zip", rar) == ModShare.Kind.RAR, "a RAR named .zip is a RAR: the bytes count, not the name");
        check(ModShare.kind("mod.7z", null, sevenZip) == ModShare.Kind.SEVEN_ZIP, "a 7z");
        check(ModShare.kind("mod.zip", "application/zip", b('<', 'h', 't', 'm', 'l', '>', 0, 0)) == ModShare.Kind.OTHER, "a page saved as .zip is not a zip");
        check(ModShare.kind("mod.zip", "application/zip", new byte[0]) == ModShare.Kind.OTHER, "an empty file");
        check(ModShare.kind("Mod.RAR", null, null) == ModShare.Kind.RAR && ModShare.kind(null, "application/x-7z-compressed", null) == ModShare.Kind.SEVEN_ZIP
                && ModShare.kind("a.zip", null, null) == ModShare.Kind.ZIP && ModShare.kind("a.txt", "text/plain", null) == ModShare.Kind.OTHER, "unread: by name and type");

        String mk = "0100152000022000", zelda = "01007EF00011E000";
        List<String> library = Arrays.asList(mk, zelda);
        List<String> atmosphere = Arrays.asList("atmosphere/", "atmosphere/contents/0100152000022000/", "atmosphere/contents/0100152000022000/romfs/Course/x.szs");
        check(ModShare.titleIds(atmosphere).equals(Collections.singleton(mk)), "the title ID folder of an Atmosphère layout");
        check(ModShare.titleIds(Arrays.asList("01007ef00011e000/romfs/a.bin", "readme/0100152000022000")).equals(Collections.singleton(zelda)), "lower case, and never a file's own name");
        check(ModShare.games(atmosphere, library, id -> false).equals(Collections.singletonList(mk)), "the game the zip names");
        check(ModShare.games(Arrays.asList("CTGP-DX/romfs/x"), library, id -> id.equals(mk)).equals(Collections.singletonList(mk)), "a mod the kit list knows by its files, without a title ID folder");
        check(ModShare.games(atmosphere, library, id -> id.equals(zelda)).equals(Collections.singletonList(zelda)), "a known mod comes before a folder name");
        check(ModShare.games(Arrays.asList("0100000000010000/romfs/a"), library, id -> false).isEmpty(), "a game the library has not: the player picks");
        check(ModShare.games(Arrays.asList("romfs/a"), library, id -> false).isEmpty(), "nothing names a game: the player picks");
        check(ModShare.games(Arrays.asList("0100152000022000/romfs/a", "01007EF00011E000/romfs/b"), library, id -> false).size() == 2, "two games: the player picks");
        System.out.println("ok");
    }
}
