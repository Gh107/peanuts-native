"""JVM unit tests for NSP Direct Stage 2 Java classes:
dev.peanuts.build.NspDirect, dev.peanuts.app.DumpLayout, RomfsCheck, Pack, and GameFilesBridge (a mod port's reads of the game, #1552).

Compiles with javac -Xlint:all -Werror and runs under java with no Android SDK dependency.
"""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
MAIN = REPO / 'app/src/main/java'
UP = MAIN / 'dev/peanuts/app'
BUILD = MAIN / 'dev/peanuts/build'

BUILD_CONFIG_STUB = r'''package dev.peanuts.app;
public final class BuildConfig {
    public static final String NX_PROFILES = "0100AAAA0000B000\tDirect Test Game\t100\tdeadbeef0000\t131072 main=11112222333344445555666677778888";
    public static final String NX_DMSH_VK_CHAIN = "6607c8d19abc";
    public static final String NX_DMSH_VK_ABI = "01b52a48538b";
    public static final String NX_DMSH_VK_ABI_COMPAT = "";
}
'''

# A stand-in for the importer's JNI class (NspDirect reads through the reader NxApp gives it, NspDirectWiring.test_native_reader): unarmed, a read fails as in an app without the importer; armed, every read
# finds nothing and lastError gives err (#1552: a file the game lacks against a read that fails)
NATIVE_STUB = r'''package dev.peanuts.importer;

public final class Native {
    public static volatile boolean armed;
    public static volatile String err = "";
    private Native() {}
    public static byte[] readRomfsFile(String spec, String relPath, int maxBytes) {
        if (!armed) throw new UnsupportedOperationException("no importer in this test");
        return null;
    }
    public static String lastError() { return err; }
    public static int keys(String prodKeys) { return -1; }
}
'''

RUNNER = r'''package dev.peanuts.app;

import dev.peanuts.build.NspDirect;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Set;

public final class NspDirectJvmTest {
    private static int checks = 0;

    private static void check(boolean cond, String msg) {
        checks++;
        if (!cond) throw new AssertionError("FAIL: " + msg);
    }

    private static byte[] makeNpdm(long tid) {
        byte[] b = new byte[0x98];
        b[0] = 'M'; b[1] = 'E'; b[2] = 'T'; b[3] = 'A';
        b[0x70] = (byte) 0x80;
        b[0x74] = 0x18;
        b[0x80] = 'A'; b[0x81] = 'C'; b[0x82] = 'I'; b[0x83] = '0';
        for (int i = 0; i < 8; i++) b[0x90 + i] = (byte) ((tid >>> (8 * i)) & 0xff);
        return b;
    }

    private static byte[] makeNso(String buildHex32) {
        byte[] b = new byte[0x60];
        b[0] = 'N'; b[1] = 'S'; b[2] = 'O'; b[3] = '0';
        for (int i = 0; i < 16; i++) {
            b[0x40 + i] = (byte) Integer.parseInt(buildHex32.substring(i * 2, i * 2 + 2), 16);
        }
        return b;
    }

    private static void putLe32(byte[] b, int o, int v) {
        b[o] = (byte) v; b[o + 1] = (byte) (v >>> 8); b[o + 2] = (byte) (v >>> 16); b[o + 3] = (byte) (v >>> 24);
    }

    private static void putLe64(byte[] b, int o, long v) {
        putLe32(b, o, (int) v); putLe32(b, o + 4, (int) (v >>> 32));
    }

    private static byte[] makePfs0(String... names) {
        byte[][] nb = new byte[names.length][];
        int strLen = 0;
        for (int i = 0; i < names.length; i++) {
            nb[i] = (names[i] + "\0").getBytes(StandardCharsets.UTF_8);
            strLen += nb[i].length;
        }
        byte[] out = new byte[16 + names.length * 24 + strLen];
        out[0] = 'P'; out[1] = 'F'; out[2] = 'S'; out[3] = '0';
        putLe32(out, 4, names.length);
        putLe32(out, 8, strLen);
        int soff = 0;
        for (int i = 0; i < names.length; i++) {
            putLe32(out, 16 + i * 24 + 16, soff);
            System.arraycopy(nb[i], 0, out, 16 + names.length * 24 + soff, nb[i].length);
            soff += nb[i].length;
        }
        return out;
    }

    private static byte[] makeHfs0(String[] names, long[] offs) {
        byte[][] nb = new byte[names.length][];
        int strLen = 0;
        for (int i = 0; i < names.length; i++) {
            nb[i] = (names[i] + "\0").getBytes(StandardCharsets.UTF_8);
            strLen += nb[i].length;
        }
        byte[] out = new byte[16 + names.length * 64 + strLen];
        out[0] = 'H'; out[1] = 'F'; out[2] = 'S'; out[3] = '0';
        putLe32(out, 4, names.length);
        putLe32(out, 8, strLen);
        int soff = 0;
        for (int i = 0; i < names.length; i++) {
            putLe64(out, 16 + i * 64, offs[i]);
            putLe32(out, 16 + i * 64 + 16, soff);
            System.arraycopy(nb[i], 0, out, 16 + names.length * 64 + soff, nb[i].length);
            soff += nb[i].length;
        }
        return out;
    }

    private static byte[] makeXci(String... secureNames) {
        byte[] sec = makeHfs0(secureNames, new long[secureNames.length]);
        byte[] rootHfs = makeHfs0(new String[] {"secure"}, new long[] {0L});
        int rootOff = 0x200;
        byte[] out = new byte[rootOff + rootHfs.length + sec.length];
        out[0x100] = 'H'; out[0x101] = 'E'; out[0x102] = 'A'; out[0x103] = 'D';
        putLe64(out, 0x130, rootOff);
        putLe64(out, 0x138, rootHfs.length);
        System.arraycopy(rootHfs, 0, out, rootOff, rootHfs.length);
        System.arraycopy(sec, 0, out, rootOff + rootHfs.length, sec.length);
        return out;
    }

    private static void checkParity(File dir, String label) throws IOException {
        NspDirect.Manifest a = NspDirect.read(dir);
        DumpLayout.Direct.Manifest b = DumpLayout.Direct.read(dir);
        check(a.version == b.version, "parity(" + label + ") version");
        check(a.base.equals(b.base), "parity(" + label + ") base");
        check((a.update == null) == (b.update == null) && (a.update == null || a.update.equals(b.update)), "parity(" + label + ") update");
        check(a.romfsSpec().equals(b.romfsSpec()), "parity(" + label + ") romfsSpec");
        check(a.aoc.size() == b.aoc.size(), "parity(" + label + ") aoc count");
        for (Map.Entry<Integer, NspDirect.Aoc> e : a.aoc.entrySet()) {
            DumpLayout.Direct.Aoc ba = b.aoc.get(e.getKey());
            check(ba != null && ba.index == e.getValue().index && ba.titleId.equals(e.getValue().titleId) && ba.file.equals(e.getValue().file),
                    "parity(" + label + ") aoc " + e.getKey());
        }
        check(NspDirect.filesExist(dir) == DumpLayout.Direct.filesExist(dir), "parity(" + label + ") filesExist");
        check(NspDirect.missingFiles(dir).equals(DumpLayout.Direct.missing(dir)), "parity(" + label + ") missingFiles");
    }

    private static void checkBothReject(File dir, String label) {
        boolean aThrew = false, bThrew = false;
        try { NspDirect.read(dir); } catch (IOException e) { aThrew = true; }
        try { DumpLayout.Direct.read(dir); } catch (IOException e) { bThrew = true; }
        check(aThrew && bThrew, "parity(" + label + ") both reject with IOException (a=" + aThrew + ", b=" + bThrew + ")");
    }

    public static void main(String[] args) throws Exception {
        File root = new File(args[0]);
        File home = new File(root, "GameHome");
        File direct = new File(home, "direct");
        File exefs = new File(direct, "updates/131072/exefs");
        check(exefs.mkdirs(), "mkdirs exefs");
        Files.write(new File(exefs, "main").toPath(), makeNso("11112222333344445555666677778888"));
        Files.write(new File(exefs, "main.npdm").toPath(), makeNpdm(0x0100AAAA0000B000L));

        File baseNsp = new File(root, "game_base.nsp");
        File updNsp = new File(root, "game_upd.nsp");
        File dlcNsp = new File(root, "game_dlc1.nsp");
        File nszFile = new File(root, "game.nsz");
        Files.write(baseNsp.toPath(), new byte[] {'P', 'F', 'S', '0'});
        Files.write(updNsp.toPath(), new byte[] {'P', 'F', 'S', '0'});
        Files.write(dlcNsp.toPath(), new byte[] {'P', 'F', 'S', '0'});
        Files.write(nszFile.toPath(), new byte[] {'P', 'F', 'S', '0'});

        String manifest = "format\t1\n"
                + "title_id\t0100AAAA0000B000\n"
                + "version\t131072\n"
                + "base\t" + baseNsp.getAbsolutePath() + "\n"
                + "update\t" + updNsp.getAbsolutePath() + "\n"
                + "aoc\t1\t0100AAAA0000C001\t" + dlcNsp.getAbsolutePath() + "\n";
        Files.write(new File(direct, NspDirect.MANIFEST).toPath(), manifest.getBytes(StandardCharsets.UTF_8));

        // 1. NspDirect helpers
        check(NspDirect.isDirect(direct), "isDirect true");
        check(!NspDirect.isDirect(home), "isDirect false on parent");
        check(NspDirect.gameHome(direct).equals(home), "gameHome of direct/ is parent");
        check(NspDirect.filesExist(direct), "filesExist true");
        check(NspDirect.missingFiles(direct).isEmpty(), "missingFiles empty");
        String wantSpec = "nsp:" + baseNsp.getAbsolutePath() + "|" + updNsp.getAbsolutePath();
        check(NspDirect.romfsSpec(direct).equals(wantSpec), "romfsSpec matches");
        check(NspDirect.toNativeSpec(NspDirect.pythonRomfsPath(direct)).equals(wantSpec), "toNativeSpec romfs");
        check(NspDirect.toNativeSpec(NspDirect.pythonAocPaths(direct).get(0)).equals("nsp:" + dlcNsp.getAbsolutePath() + "|aoc/1"), "toNativeSpec aoc/1");

        // canDirect accepts NSP/XCI and refuses NSZ/XCZ and pipe paths
        check(NspDirect.canDirect(Arrays.asList(baseNsp, updNsp, dlcNsp)), "canDirect true for NSPs");
        check(!NspDirect.canDirect(Arrays.asList(baseNsp, nszFile)), "canDirect false for NSZ");
        check(!NspDirect.canDirect(List.of(new File(root, "bad|name.nsp"))), "canDirect false for pipe");

        // Existing format 1 games can play. A rebuild records the exact selection.
        check(!NspDirect.upToDate(direct, "0100AAAA0000B000", Arrays.asList(baseNsp, updNsp, dlcNsp)), "upgrade old manifest on rebuild");
        String pick = "0100AAAA0000B000/131072/" + "a".repeat(32) + "/" + "b".repeat(32);
        String addon = "0100AAAA0000B000/0/0100AAAA0000C001/" + "c".repeat(32);
        String v2 = manifest.replace("format\t1", "format\t2").stripTrailing() + "\t" + addon + "\npick\t" + pick + "\n";
        for (File f : Arrays.asList(baseNsp, updNsp, dlcNsp))
            v2 += "source\t" + f.length() + "\t" + f.lastModified() / 1000 + "\t" + f + "\n";
        Files.writeString(new File(direct, NspDirect.MANIFEST).toPath(), v2);
        checkParity(direct, "selected");
        check(!NspDirect.upToDate(direct, "0100AAAA0000C000", Arrays.asList(baseNsp, updNsp, dlcNsp)), "same files, different game");
        check(NspDirect.romfsSpec(direct).equals(wantSpec + "|pick/" + pick), "selected program");
        check(DumpLayout.Direct.read(direct).aoc.get(1).target().equals(NspDirect.read(direct).aocSpec(1)), "same selected DLC");
        long timestamp = updNsp.lastModified();
        byte[] oldUpdate = Files.readAllBytes(updNsp.toPath());
        Files.write(updNsp.toPath(), new byte[oldUpdate.length + 1000]);
        check(updNsp.setLastModified(timestamp) && !NspDirect.upToDate(direct, "0100AAAA0000B000", Arrays.asList(baseNsp, updNsp, dlcNsp)), "same timestamp, different size");
        Files.write(updNsp.toPath(), oldUpdate);
        check(updNsp.setLastModified(timestamp), "restore timestamp");

        // upToDate + referencedFiles (Free up space safety)
        check(NspDirect.upToDate(direct, "0100AAAA0000B000", Arrays.asList(baseNsp, updNsp, dlcNsp)), "upToDate true for same inputs");
        check(!NspDirect.upToDate(direct, "0100AAAA0000B000", Arrays.asList(baseNsp, updNsp)), "upToDate false when DLC list changed");
        File killed = new File(direct, NspDirect.MANIFEST + ".partial");
        check(killed.createNewFile() && !NspDirect.upToDate(direct, "0100AAAA0000B000", Arrays.asList(baseNsp, updNsp, dlcNsp)), "upToDate false after an import killed in its swap");
        check(NspDirect.unfinished(direct), "Home asks for a build after an import killed in its swap");
        check(killed.delete() && NspDirect.upToDate(direct, "0100AAAA0000B000", Arrays.asList(baseNsp, updNsp, dlcNsp)), "and true once it is right again");
        File code = new File(direct, "updates/131072/exefs/main"), aside = new File(root, "main-aside");
        check(!NspDirect.unfinished(direct) && code.renameTo(aside) && NspDirect.unfinished(direct) && aside.renameTo(code) && !NspDirect.unfinished(direct), "unfinished without the version's code");
        check(!NspDirect.unfinished(root), "a folder that is no direct game is not unfinished");
        Set<String> refs = NspDirect.referencedFiles(direct);
        check(refs.contains(NspDirect.canon(baseNsp)) && refs.contains(NspDirect.canon(updNsp)) && refs.contains(NspDirect.canon(dlcNsp)),
                "referencedFiles protects base, update, and DLC");

        Files.writeString(new File(direct, NspDirect.MANIFEST).toPath(), manifest);
        // 2. DumpLayout integration
        check(DumpLayout.versions(direct).equals(List.of(131072L)), "DumpLayout.versions finds 131072");
        check(DumpLayout.hasRomfs(direct, 131072L), "DumpLayout.hasRomfs true");
        check(DumpLayout.preparable(direct), "DumpLayout.preparable true");
        check(DumpLayout.path(direct, 131072L, "romfs").equals(NspDirect.pythonRomfsPath(direct)), "DumpLayout.path romfs");
        check(DumpLayout.path(direct, 131072L, "romfs/a/b.txt").equals(NspDirect.pythonRomfsPath(direct) + "/a/b.txt"), "DumpLayout.path romfs/sub");

        DumpLayout.Found found = DumpLayout.find(direct);
        check(found.error == null, "DumpLayout.find ok: " + found.error);
        check("0100AAAA0000B000".equals(found.titleId), "DumpLayout.find titleId");
        check(found.version == 131072L, "DumpLayout.find version");
        check(found.dlc == 1, "DumpLayout.find dlc count");

        List<DumpLayout.Item> items = DumpLayout.contents(direct, Profile.of("0100AAAA0000B000"));
        check(items.size() == 3, "DumpLayout.contents lists base, update, dlc");

        // 3. RomfsCheck via DumpLayout.Direct -> NspDirect.readRomfsFile (using test Reader hook)
        DumpLayout.setDirectRomfsReader(NspDirect::readRomfsFile);
        NspDirect.setReaderForTest((spec, rel, max) -> {
            if (spec.equals(wantSpec) && "System/RegionLangMask.txt".equals(rel)) {
                return "l1\nl2\nl3\n11112222333344445555666677778888\n".getBytes(StandardCharsets.UTF_8);
            }
            return null;
        });
        try {
            String line4 = RomfsCheck.line(DumpLayout.path(direct, 131072L, "romfs"), "System/RegionLangMask.txt", 4);
            check("11112222333344445555666677778888".equals(line4), "RomfsCheck.line reads direct NSP RomFS via hook");
            boolean missingThrew = false;
            try { RomfsCheck.line(wantSpec, "no/such/file.txt", 1); } catch (IOException e) { missingThrew = true; }
            check(missingThrew, "RomfsCheck.line throws IOException on missing file");
        } finally {
            NspDirect.setReaderForTest(null);
        }

        // 4. Pack.romfsPath and Pack.aocLinks
        File packDir = new File(root, "pack");
        check(packDir.mkdirs(), "mkdirs pack");
        Files.write(new File(packDir, "main.patched.bin").toPath(), new byte[] {1, 2, 3, 4});
        String packTsv = "format\t1\n"
                + "target\tandroid\n"
                + "title_id\t0100AAAA0000B000\n"
                + "name\tDirect Test Game\n"
                + "version\t131072\n"
                + "romfs\tnsp-direct.tsv:romfs\n"
                + "aoc\t1\tnsp-direct.tsv:aoc/1\n"
                + "modules\tmain\n"
                + "build\tmain=11112222333344445555666677778888\n";
        Files.write(new File(packDir, "pack.tsv").toPath(), packTsv.getBytes(StandardCharsets.UTF_8));
        Pack pack = Pack.read(packDir);
        check(pack.romfsPath(direct).equals(wantSpec), "Pack.romfsPath returns nsp:<base>|<update>");
        List<String> skipped = new ArrayList<>();
        Map<String, String> links = pack.aocLinks(direct, skipped);
        check(skipped.isEmpty(), "Pack.aocLinks no skipped");
        check(dlcNsp.getAbsolutePath().equals(links.get("1.nsp")), "Pack.aocLinks maps 1.nsp -> dlcNsp");

        // 4b. A mod port's reads of the game's own files (GameFilesBridge.romfsFile, #1552): through the direct reader, not as a .nup
        byte[] sarc = "SARC message archive".getBytes(StandardCharsets.UTF_8);
        int[] asked = {0};
        NspDirect.setReaderForTest((spec, rel, max) -> {
            asked[0] = max;
            if (spec.equals(wantSpec) && "UI/USen/message.sarc".equals(rel)) return sarc;
            if (spec.equals(wantSpec) && "UI/Big/message.sarc".equals(rel)) return new byte[max];   // as large as the read gives: maybe cut short
            if ("UI/Bad/message.sarc".equals(rel)) throw new IOException("its NCA does not decrypt");
            return null;
        });
        java.util.function.BooleanSupplier keysOk = () -> true;
        try {
            check(Arrays.equals(GameFilesBridge.romfsFile(direct, packDir, "UI/USen/message.sarc", keysOk), sarc), "GameFilesBridge reads a direct game's RomFS file");
            check(asked[0] == GameFilesBridge.DIRECT_MAX, "with the whole read the importer gives");
            check(GameFilesBridge.romfsFile(direct, packDir, "UI/None/message.sarc", keysOk) == null, "GameFilesBridge: null for a file the direct game does not have");
            String big = "";
            try { GameFilesBridge.romfsFile(direct, packDir, "UI/Big/message.sarc", keysOk); } catch (IOException e) { big = e.getMessage(); }
            check(big.contains("MB or more") && big.contains("Turn off Load NSP / XCI directly") && big.endsWith("then try again."), "GameFilesBridge refuses a file the read may have cut short, saying what to do");
            String bad = "";
            try { GameFilesBridge.romfsFile(direct, packDir, "UI/Bad/message.sarc", keysOk); } catch (IOException e) { bad = e.getMessage(); }
            check(bad.contains("does not decrypt"), "GameFilesBridge: a read that fails is an error, not a file the game lacks");
            asked[0] = -1;
            String keys = "";
            try { GameFilesBridge.romfsFile(direct, packDir, "UI/USen/message.sarc", () -> false); } catch (IOException e) { keys = e.getMessage(); }
            check(keys.startsWith("Your keys did not load") && keys.endsWith("then try again.") && asked[0] == -1, "GameFilesBridge: keys that do not load stop the install before any read");
        } finally {
            NspDirect.setReaderForTest(null);
        }

        // 4c. Through the importer (a stand-in, dev.peanuts.importer.Native below): null only for this read's own "not found", else the importer's reason
        dev.peanuts.importer.Native.armed = true;
        NspDirect.setNativeReader(dev.peanuts.importer.Native::readRomfsFile);
        try {
            dev.peanuts.importer.Native.err = wantSpec + ": UI/None/message.sarc not found";
            check(GameFilesBridge.romfsFile(direct, packDir, "UI/None/message.sarc", keysOk) == null, "importer: a file the game lacks is null");
            String why = "";
            dev.peanuts.importer.Native.err = "DM_NX_KEYS is not set and keys are not loaded";
            try { GameFilesBridge.romfsFile(direct, packDir, "UI/USen/message.sarc", keysOk); } catch (IOException e) { why = e.getMessage(); }
            check(why.contains("could not be read") && why.endsWith("keys are not loaded"), "importer: a read that fails says why");
            boolean other = false;
            dev.peanuts.importer.Native.err = wantSpec + ": UI/Other/message.sarc not found";
            try { GameFilesBridge.romfsFile(direct, packDir, "UI/None/message.sarc", keysOk); } catch (IOException e) { other = true; }
            check(other, "importer: another file's not found is not this read's");
            boolean longer = false;
            dev.peanuts.importer.Native.err = wantSpec + ": Other/UI/None/message.sarc not found";   // left by an earlier read of a longer path that ends in this one
            try { GameFilesBridge.romfsFile(direct, packDir, "UI/None/message.sarc", keysOk); } catch (IOException e) { longer = true; }
            check(longer, "importer: a longer path's not found is not this read's");
        } finally {
            dev.peanuts.importer.Native.armed = false;
            NspDirect.setNativeReader(null);
        }

        // 5. Missing source file behavior (DLC missing -> skipped; update missing -> DumpLayout.find & Pack.romfsPath fail clearly)
        check(dlcNsp.delete(), "delete dlcNsp");
        List<String> skipped2 = new ArrayList<>();
        Map<String, String> links2 = pack.aocLinks(direct, skipped2);
        check(links2.isEmpty() && skipped2.size() == 1, "Pack.aocLinks skips missing DLC cleanly");

        check(updNsp.delete(), "delete updNsp");
        check(!DumpLayout.hasRomfs(direct, 131072L), "DumpLayout.hasRomfs false when update missing");
        check(NspDirect.missingSummary(NspDirect.missingFiles(direct)).equals("game_upd.nsp"), "missingSummary lists missing update");
        DumpLayout.Found badFound = DumpLayout.find(direct);
        check(badFound.error != null && badFound.error.contains("NSP/XCI"), "DumpLayout.find reports missing NSP/XCI: " + badFound.error);
        boolean romfsThrew = false;
        try { pack.romfsPath(direct); } catch (IOException e) { romfsThrew = e.getMessage().contains("missing NSP/XCI"); }
        check(romfsThrew, "Pack.romfsPath throws clear IOException on missing update NSP");

        // 6. Renamed-NSZ .nsp and renamed-XCZ .xci detection (fallback to .nup)
        File plainPfs = new File(root, "plain_real.nsp");
        File renamedNsz = new File(root, "renamed_nsz.nsp");
        File plainXci = new File(root, "plain_real.xci");
        File renamedXcz = new File(root, "renamed_xcz.xci");
        Files.write(plainPfs.toPath(), makePfs0("0123456789abcdef0123456789abcdef.nca", "abcd.cnmt.nca"));
        Files.write(renamedNsz.toPath(), makePfs0("0123456789abcdef0123456789abcdef.ncz", "abcd.cnmt.nca"));
        Files.write(plainXci.toPath(), makeXci("0123456789abcdef0123456789abcdef.nca"));
        Files.write(renamedXcz.toPath(), makeXci("0123456789abcdef0123456789abcdef.NCZ"));
        check(!NspDirect.hasNczEntry(plainPfs) && NspDirect.canDirect(List.of(plainPfs)), "plain PFS0 .nsp allowed");
        check(NspDirect.hasNczEntry(renamedNsz) && !NspDirect.canDirect(List.of(renamedNsz)), "renamed-NSZ .nsp rejected for direct");
        check(!NspDirect.canDirect(Arrays.asList(plainPfs, renamedNsz)), "plain base + renamed-NSZ .nsp update rejected for direct");
        check(!NspDirect.hasNczEntry(plainXci) && NspDirect.canDirect(List.of(plainXci)), "plain XCI allowed");
        check(NspDirect.hasNczEntry(renamedXcz) && !NspDirect.canDirect(List.of(renamedXcz)), "renamed-XCZ .xci rejected for direct");
        check(NspDirect.isCompressedError("foo.nsp is a compressed dump (NSZ / XCZ: it holds abc.ncz), import it to a .nup"), "isCompressedError matches");
        check(!NspDirect.isCompressedError("keys not loaded"), "isCompressedError false on unrelated error");

        // 7. NspDirect vs DumpLayout.Direct manifest parser parity (valid + malformed)
        checkParity(direct, "missing-update");
        File pBaseOnly = new File(root, "parity_base");
        check(pBaseOnly.mkdirs(), "mkdirs parity_base");
        Files.write(new File(pBaseOnly, NspDirect.MANIFEST).toPath(),
                ("# comment\n\nformat\t1\ntitle_id\t0100aaaa0000b000\nversion\t0\nbase\t" + plainPfs.getAbsolutePath() + "\nunknown\tval\n")
                        .getBytes(StandardCharsets.UTF_8));
        checkParity(pBaseOnly, "base-only");

        File pMulti = new File(root, "parity_multi");
        check(pMulti.mkdirs(), "mkdirs parity_multi");
        Files.write(new File(pMulti, NspDirect.MANIFEST).toPath(),
                ("format\t1\ntitle_id\t0100AAAA0000B000\nversion\t196608\nbase\t" + plainPfs.getAbsolutePath()
                        + "\nupdate\t" + plainXci.getAbsolutePath()
                        + "\naoc\t1\t0100aaaa0000c001\t" + plainPfs.getAbsolutePath()
                        + "\naoc\t1000\t0100AAAA0000C3E8\t" + plainXci.getAbsolutePath() + "\n")
                        .getBytes(StandardCharsets.UTF_8));
        checkParity(pMulti, "multi-aoc");

        String[] badManifests = {
            "format\t2\nbase\t" + plainPfs.getAbsolutePath() + "\n",
            "format\t1\nversion\t0\n",
            "format\t1\nversion\tnotanumber\nbase\t" + plainPfs.getAbsolutePath() + "\n",
            "format\t1\nversion\t0\nbase\t" + plainPfs.getAbsolutePath() + "\naoc\tbad\t0100AAAA0000C001\t" + plainPfs.getAbsolutePath() + "\n",
        };
        for (int i = 0; i < badManifests.length; i++) {
            File bd = new File(root, "parity_bad_" + i);
            check(bd.mkdirs(), "mkdirs parity_bad_" + i);
            Files.write(new File(bd, NspDirect.MANIFEST).toPath(), badManifests[i].getBytes(StandardCharsets.UTF_8));
            checkBothReject(bd, "bad-" + i);
        }

        // 7b. The player's own files inside a direct folder: a new import is refused, and the folder's removal leaves them
        File held = new File(root, "held/direct"), heldCode = new File(held, "base/exefs/main"), nacp = new File(held, "base/control/control.nacp");
        File top = new File(held, "top.nsp"), inBase = new File(held, "base/game.nsp"), inCode = new File(held, "base/exefs/dlc.nsp");
        File foreign = new File(held, "updates/other.nsp"), staged = new File(held, ".staging/update.nsp"), old = new File(held, ".staging/old-base/dlc.nsp"), deep = new File(held, "base/MyDump/exefs/main"), hidden = new File(held, "base/.game.nsp"), man = new File(held, NspDirect.MANIFEST);
        for (File f : new File[] {heldCode, nacp, top, new File(held, "base/.nomedia"), new File(held, ".staging/updates/65536/exefs/main"), new File(held, ".staging/old-base/exefs/sdk")}) { f.getParentFile().mkdirs(); Files.write(f.toPath(), new byte[] {1}); }
        check(NspDirect.playersFile(new File(root, "none/direct"), Arrays.asList(baseNsp)) == null, "a first import has nothing in its way");
        check(NspDirect.playersFile(held, Arrays.asList(baseNsp, top)) == null, "the importer's files, and a dump beside its folders, are in nobody's way");
        for (File f : new File[] {inBase, inCode, foreign, staged, old, deep, hidden}) {
            f.getParentFile().mkdirs();
            Files.write(f.toPath(), new byte[] {2});
            check(f.equals(NspDirect.playersFile(held, Arrays.asList(top, f))), "found before the import: " + f);
            check(f.equals(NspDirect.playersFile(held, Arrays.asList(baseNsp))), "found though it is no input: " + f);
            check(f.delete(), "removed again");
        }
        java.nio.file.Path alias = new File(root, "alias").toPath();
        if (File.separatorChar == '\\') {
            // Windows directory junctions exercise the same alias without a symlink privilege.
            Process junction = new ProcessBuilder("cmd.exe", "/c", "mklink", "/J", "alias", "held\\direct").directory(root).start();
            check(junction.waitFor() == 0 && Files.isSameFile(alias, held.toPath()), "directory junction");
        } else Files.createSymbolicLink(alias, held.toPath());   // as /sdcard for /storage/emulated/0
        Files.write(staged.toPath(), new byte[] {2});
        check(staged.equals(NspDirect.playersFile(held, Arrays.asList(alias.resolve(".staging/update.nsp").toFile()))), "an input under another name of the folder");
        for (File f : new File[] {inBase, inCode, foreign, old, deep, hidden}) { f.getParentFile().mkdirs(); Files.write(f.toPath(), new byte[] {2}); }
        Files.write(man.toPath(), ("format\t1\ntitle_id\t0100AAAA0000B000\nversion\t0\nbase\t" + alias.resolve("base/game.nsp") + "\nupdate\t" + staged + "\naoc\t1\t0100AAAA0000C001\t"
                + alias.resolve("base/exefs/dlc.nsp") + "\n").getBytes(StandardCharsets.UTF_8));
        NspDirect.deleteDirectDir(held);
        for (File f : new File[] {top, inBase, inCode, foreign, staged, old, deep, hidden}) check(f.isFile(), "deleteDirectDir kept the player's " + f);
        check(!heldCode.exists() && !new File(held, ".staging/updates").exists() && !new File(held, ".staging/old-base/exefs").exists() && !nacp.getParentFile().exists() && !man.exists(), "and removed what the importer made");

        // 8. deleteDirectDir removes direct/ cleanly without touching referenced original NSPs
        NspDirect.deleteDirectDir(direct);
        check(!direct.exists(), "deleteDirectDir removed direct/");
        check(baseNsp.isFile(), "deleteDirectDir preserved original base NSP");

        System.out.println("ok " + checks);
    }
}
'''


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class NspDirectJavaTests(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='nspdirect_jvm_') as tmp:
            root = Path(tmp)
            classes = root / 'classes'
            classes.mkdir()
            stub = root / 'BuildConfig.java'
            stub.write_text(BUILD_CONFIG_STUB, encoding='utf-8')
            runner = root / 'NspDirectJvmTest.java'
            runner.write_text(RUNNER, encoding='utf-8')
            srcs = [
                BUILD / 'Compressed.java',
                BUILD / 'NspDirect.java',
                *(UP / f'{n}.java' for n in ('Nup', 'Nsp', 'Zstd', 'Pack', 'DumpLayout', 'BuildCheck', 'RomfsCheck', 'Profile', 'ShaderLibs', 'GameFilesBridge')),
                stub,
                runner,
            ]
            # NspDirect uses Importer.CLASS and Importer.lastError(); Importer.java imports org.json and more of dev.peanuts.importer.Native, so a stub
            # with those two, lastError through the Native stand-in below
            imp_stub = root / 'Importer.java'
            imp_stub.write_text('package dev.peanuts.build;\nfinal class Importer {\n    static final String CLASS = "dev.peanuts.importer.Native";\n'
                                '    static String lastError() { String s = dev.peanuts.importer.Native.lastError(); return s == null ? "" : s; }\n}\n', encoding='utf-8')
            srcs.append(imp_stub)
            native_stub = root / 'Native.java'
            native_stub.write_text(NATIVE_STUB, encoding='utf-8')
            srcs.append(native_stub)

            c = subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', str(classes), *map(str, srcs)],
                               capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stdout + c.stderr)

            run_dir = root / 'work'
            run_dir.mkdir()
            r = subprocess.run(['java', '-Dfile.encoding=UTF-8', '-cp', str(classes), 'dev.peanuts.app.NspDirectJvmTest', str(run_dir)],
                               capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout.strip(), r'^ok \d+$')


class NspDirectWiring(unittest.TestCase):
    """Source checks: direct NSP/XCI only for a choice it gives (FileChoice.asAll, #1183), and every mods home through NspDirect.gameHome"""

    def read(self, p):
        return Path(p).read_text(encoding='utf-8')

    def test_native_reader(self):
        # every process of the app starts with NxApp: the direct reads go to the importer there, with the player's keys when it needs them
        app = self.read(UP / 'NxApp.java')
        self.assertRegex(app, r'NspDirect\.setNativeReader\(\(spec, clean, maxBytes\) ->\s*dev\.peanuts\.build\.Importer\.readRomfsFileWithKeys\(spec, clean, maxBytes, dev\.peanuts\.build\.NspDirect\.getKeysPath\(\)\)\);')
        self.assertIn('android:name=".NxApp"', self.read(MAIN.parent / 'AndroidManifest.xml'))
        imp = self.read(BUILD / 'Importer.java')
        body = imp[imp.index('public static byte[] readRomfsFileWithKeys('):]
        self.assertIn('dev.peanuts.importer.Native.readRomfsFile(spec, clean, maxBytes)', body[:body.index('\n    }\n')])

    def test_the_choice(self):
        svc = self.read(BUILD / 'BuildService.java')
        self.assertIn('boolean ok = r.take.asAll(Importer.parts(inputs, importId(r)));', svc)
        self.assertIn('NspDirect.canDirect(inputs) && directTakes(r, inputs)) {', svc, 'a fresh build goes direct only for a choice direct gives')
        self.assertIn('boolean takeOk = directTakes(r, desired);', svc)
        self.assertIn('if (takeOk && NspDirect.upToDate(r.base, r.titleId, desired)) {', svc, 'a direct game rebuilt with another choice becomes a .nup')
        self.assertIn('File nup = runNupImport(r, desired, dir, out, false, dir, packVolume);', svc, "the .nup from the direct folder's files, with the choice")
        self.assertIn('public boolean asAll(Collection<Reimport.Part> files) { return all() || !files.isEmpty() && holds(files, files); }',
                      self.read(BUILD / 'FileChoice.java'))
        g = self.read(MAIN / 'dev/peanuts/ui/GameSheet.java')
        self.assertIn('|| !title.base.needsImport() || !directChoiceOk() || nupForPrograms() != null) return false;', g, "the page says direct only when the build goes direct")
        self.assertIn('getBoolean("direct_nsp", false)', self.read(MAIN / 'dev/peanuts/PeanutsPrefs.java'), 'off unless the player turns it on')

    def test_mods_home(self):
        old = 'isDirectory() ? game : game.getParentFile()'
        files = [UP / 'CheatsBridge.java', UP / 'GameActivity.java', UP / 'MainActivity.java',
                 *sorted((MAIN / 'dev/peanuts/mods').glob('*.java')), *sorted((MAIN / 'dev/peanuts/local').glob('*.java'))]
        for f in files:
            text = self.read(f)
            self.assertNotIn(old, text, f'{f.name}: the mods home is NspDirect.gameHome (a direct game keeps its mods beside direct/)')
            self.assertNotIn('gd.isDirectory() ? gd : gd.getParentFile()', text, f.name)
            self.assertNotIn('gameDir.isDirectory() ? gameDir : gameDir.getParentFile()', text, f.name)


    def test_direct_base_version(self):
        scanner = self.read(MAIN / 'dev/peanuts/ui/LibraryScanner.java')
        self.assertIn('long directBaseVersion = -1;', scanner)
        self.assertIn('if (t.base.isDirect() && t.directBaseVersion >= 0) return t.directBaseVersion;', scanner)
        self.assertIn('t.base.titleId.equals(s.titleId) && samePath(s.file.getPath(), baseFile.getPath())', scanner)
        self.assertIn('t.base.isNup() && !t.base.readOnlyPackage() && t.base.titleId.equals(s.titleId)) {\n                t.originals.add(s);',
                      scanner, 'direct files must never enter originals (Free up space deletes originals)')


if __name__ == '__main__':
    unittest.main()
