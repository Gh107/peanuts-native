package dev.peanuts.app;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;
import java.util.zip.ZipOutputStream;

/**
 * Saves without All files access (SaveZip) and a game whose file is gone (GameFile), on the JVM: where a backup goes, a backup written as a zip and read back, a
 * changed zip caught, Import's unpacking (zip slip and limits refused) and what it restores from, then a restore from an imported zip through SaveStore. Compiled
 * with SaveZip, SaveStore, PackZip, CopyPlan, GameFile, GameList and their dependencies. Argument: a scratch folder. Prints "ok &lt;n&gt;".
 */
public final class SaveZipJvmTest {
    private static int n;

    static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
        n++;
    }

    static void write(File f, String s) throws IOException {
        f.getParentFile().mkdirs();
        Files.write(f.toPath(), s.getBytes(StandardCharsets.UTF_8));
    }

    static String read(File f) throws IOException { return new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8); }

    private static void archiveSibling(File t) throws IOException {
        File s = new File(t, "live"), bk = new File(t, "bk");
        write(new File(s, "slot"), "one");
        File dir = SaveStore.backup(s, bk, "b").dir;
        String mf = "b" + SaveStore.MANIFEST;
        String[][] entries = {{mf, read(new File(bk, mf))}, {"b/"}, {"b/main/"}, {"b/main/slot", "one"}, {"other/file", "two"}};
        check(SaveZip.check(new ByteArrayInputStream(zip(entries)), dir) != null, "verify the whole zip including unexpected siblings");
    }

    static byte[] zip(String[][] entries) throws IOException {
        ByteArrayOutputStream b = new ByteArrayOutputStream();
        try (ZipOutputStream z = new ZipOutputStream(b)) {
            for (String[] e : entries) {
                z.putNextEntry(new ZipEntry(e[0]));
                if (e.length > 1) z.write(e[1].getBytes(StandardCharsets.UTF_8));
                z.closeEntry();
            }
        }
        return b.toByteArray();
    }

    private static void archiveManifest(File t) throws IOException {
        File s = new File(t, "live"), bk = new File(t, "bk");
        write(new File(s, "slot"), "one");
        File dir = SaveStore.backup(s, bk, "b").dir;
        String mf = "b" + SaveStore.MANIFEST;
        String[][] entries = {{mf, "broken"}, {"b/"}, {"b/main/"}, {"b/main/slot", "one"}};
        check(SaveZip.check(new ByteArrayInputStream(zip(entries)), dir) != null, "verify the manifest bytes in the exported zip");
    }

    static String refused(byte[] zip, File stage) {
        try {
            SaveZip.unpack(new ByteArrayInputStream(zip), stage);
            return null;
        } catch (IOException e) {
            return e.getMessage();
        }
    }

    private static void damagedCopy(File t) throws IOException {
        File s = new File(t, "live"), bk = new File(t, "backups"), stamp = new File(t, "stamp");
        write(new File(s, "slot"), "live");
        File copy = SaveStore.backup(s, bk, "copy").dir;
        write(new File(copy, "main/slot"), "lost");
        check(!SaveStore.backedUp(s, bk), "a damaged copy cannot suppress a backup");
        check(SaveStore.beforeNewBuild(s, List.of(), bk, "next", stamp, "v2").size() == 1,
                "a new build replaces missing protection even if the old manifest matches");
    }

    public static void main(String[] args) throws Exception {
        File t = new File(args[0]);
        where(t);
        damagedCopy(new File(t, "damagedCopy"));
        roundTrip(t);
        deviceOnly(new File(t, "deviceOnly"));
        cloudSnapshot(t);
        previousCloudCopy(t);
        unpacking(t);
        changingParts(new File(t, "changingParts"));
        gone();
        incompleteSet(new File(t, "incompleteSet"));
        System.out.println("ok " + n);
    }

    private static void deviceOnly(File t) throws IOException {
        File bk = new File(t, "backups");
        File only = new File(t, "only");
        write(new File(SaveStore.device(only), "settings"), "device");
        SaveStore.backup(only, bk, "only");
        check(SaveStore.beforeNewBuild(only, List.of(), bk, "next", new File(t, "only-stamp"), "v3").isEmpty(),
                "a device-only backup has no synthetic main folder");
    }

    static void cloudSnapshot(File t) throws IOException {
        File save = new File(t, "cloud-save"), staging = new File(t, "staging");
        save.mkdirs();
        byte[] noise = new byte[131072];
        new java.util.Random(7).nextBytes(noise);
        Files.write(new File(save, "data").toPath(), noise);
        write(new File(SaveStore.device(save), "part"), "original");
        String hash = SaveCloudArchive.inspect(SaveStore.parts(save)).sha256;
        long size;
        try (SaveCloudArchive zip = SaveCloudArchive.stage(save, staging, "sample", 0, hash)) {
            size = zip.file.length();
            check(size > noise.length, "incompressible archive");
        }
        try (SaveCloudArchive zip = SaveCloudArchive.stage(save, staging, "sample", size, hash)) {
            check(zip.file.length() == size, "exact archive cap");
        }
        try (SaveCloudArchive zip = SaveCloudArchive.stage(save, staging, "sample", size - 1, hash)) {
            throw new AssertionError("oversize archive");
        } catch (IOException e) { check(e.getMessage().contains("size limit"), "refused over cap"); }
        write(new File(SaveStore.device(save), "part"), "modified");
        try (SaveCloudArchive zip = SaveCloudArchive.stage(save, staging, "sample", 0, hash)) {
            throw new AssertionError("approved hash no longer matches");
        } catch (IOException e) { check(e.getMessage().contains("changed"), "stale inspection refused"); }
        check(staging.list().length == 0, "all staging data removed");
        check(!SaveStore.inUse(save), "backup released save lock");
    }

    static void previousCloudCopy(File t) throws IOException {
        File save = new File(t, "previous"), staging = new File(t, "temp"), backups = new File(t, "retained");
        String user = "0123456789abcdef0123456789abcdef";
        java.util.Set<String> pinned = new java.util.HashSet<>();
        for (int i = 0; i < 5; i++) {
            write(new File(save, "data"), "version " + i);
            String hash = SaveCloudArchive.inspect(SaveStore.parts(save)).sha256;
            String stamp = "20261231-00000" + i;
            try (SaveCloudArchive zip = SaveCloudArchive.stage(save, staging, "sample", 0, hash)) {
                try {
                    SaveCloudArchive.keepPrevious(zip.file, backups, stamp, "webdav", user, "wrong", pinned);
                    throw new AssertionError("stale cloud listing accepted");
                } catch (IOException expected) { check(expected.getMessage().contains("verify"), "verified hash"); }
                for (int attempt = 0; attempt < 2; attempt++)
                    SaveCloudArchive.keepPrevious(zip.file, backups, stamp, "webdav", user, hash, pinned);
                if (i == 0) {
                    pinned.add(SaveStore.list(backups).get(0).name);
                    SaveCloudArchive.keepPrevious(zip.file, backups, stamp, "folder", user, hash, pinned);
                    SaveCloudArchive.keepPrevious(zip.file, backups, stamp, "webdav", SaveStore.FIRST_USER, hash, pinned);
                }
            }
        }
        List<SaveStore.Backup> copies = SaveStore.list(backups);
        check(copies.size() == 6, "three versions plus pinned, other provider and other player");
        check(backups.list().length == 12, "no partial directories or orphan manifests");
        SaveStore.Backup latest = copies.get(0);
        check(user.equals(latest.user) && latest.source.isEmpty(), "local owner without remote paths");
        check(SaveStore.when(latest.name).contains("previous cloud save"), "restore label");
        // Simulate a stop between writing the manifest and publishing its directory.
        File partial = new File(backups, SaveStore.PARTIAL + latest.name);
        check(latest.dir.renameTo(partial), "stage interrupted cloud copy");
        File abandoned = Files.createTempDirectory(backups.toPath(), SaveStore.PARTIAL + "cloud-").toFile();
        SaveStore.cleanStale(backups, System.currentTimeMillis() + SaveStore.STALE_MS + 10000);
        check(!abandoned.exists() && !partial.exists() && latest.dir.isDirectory(), "recover only the verified copy");
        File restored = new File(t, "recovered");
        SaveStore.restore(latest.dir, restored, new File(t, "before"), "restore");
        check("version 4".equals(read(new File(restored, "data"))), "previous cloud copy restores");
        File broken = new File(t, "broken.zip");
        Files.write(broken.toPath(), zip(new String[][]{{"unrelated", "not a backup"}}));
        try {
            SaveCloudArchive.keepPrevious(broken, backups, "20261231-010000", "folder", user, "", pinned);
            throw new AssertionError("missing manifest accepted");
        } catch (SaveCloudArchive.UnreadableBackup expected) {
            check(expected.getMessage().contains("Delete from cloud"), "missing manifest recovery");
        }
        Files.write(broken.toPath(), new byte[]{1, 2, 3});
        try {
            SaveCloudArchive.keepPrevious(broken, backups, "20261231-010001", "folder", user, "", pinned);
            throw new AssertionError("broken archive accepted");
        } catch (SaveCloudArchive.UnreadableBackup expected) {
            check(expected.getMessage().contains("Delete from cloud"), "broken archive recovery");
        }
        check(backups.list().length == 12, "failed copies leave backups alone");
    }

    static void where(File t) {
        File app = new File(t, "Android/data/dev.nxnative.android/files"), shared = new File(t, "Switch2/save-backups/040074A01BF12000");
        check(SaveZip.appBackups(app, "040074A01BF12000").equals(new File(app, "save-backups/040074A01BF12000")), "the app's own backups folder");
        check(!SaveZip.export(shared, app, true), "a writable shared folder: backups go there");
        check(SaveZip.export(shared, app, false), "not writable (no All files access): export a zip");
        check(SaveZip.export(new File(app, "picked/0123456789abcdef/save-backups/040074A01BF12000"), app, true), "a folder inside app storage: export (it goes with the app)");
        new File(t, "Switch2").mkdirs();
        check(SaveZip.writable(shared), "writable: the nearest existing folder decides");
        // the superuser may write to / (a container, WSL's default user), so the refusal is checked as any other user
        if (new File("/").canWrite()) System.err.println("not checked as this user (it may write to /): a folder under / that does not exist is not writable");
        else check(!SaveZip.writable(new File("/nonexistent-root-xyz/a")), "not writable: the nearest existing folder decides");
        check(SaveZip.zipName("040074A01BF12000", "20261108-101010").equals("save-040074A01BF12000-20261108-101010.zip"), "zip name");
    }

    private static void changingParts(File t) throws IOException {
        File bk = new File(t, "backups");
        // Introduce a new save part between the first scan and verification, without a timing race.
        File changing = new File(t, "changing") {
            private static final long serialVersionUID = 1L;
            int scans;
            @Override public String[] list() {
                if (++scans == 2) {
                    try { write(new File(SaveStore.device(this), "new"), "created during copy"); }
                    catch (IOException e) { throw new AssertionError(e); }
                }
                return super.list();
            }
        };
        write(new File(changing, "slot"), "one");
        try { SaveStore.backupRunning(changing, bk, "running"); check(false, "a new device save invalidates the snapshot"); }
        catch (IOException expected) { n++; }
    }

    static void roundTrip(File t) throws IOException {
        File save = new File(t, "rt/saves/040074A01BF12000"), backups = new File(t, "rt/backups");
        write(new File(save, "user/slot0.bin"), "slot zero");
        write(new File(save, "system.dat"), "system");
        new File(save, "empty").mkdirs();
        File nested = new File(save, "nested");
        try { SaveStore.backup(save, nested, "bad"); check(false, "overlapping backup accepted"); }
        catch (IOException expected) { n++; }
        check(!nested.exists(), "refusing a backup leaves the save tree untouched");
        write(new File(SaveStore.device(save), "device.bin"), "device");
        SaveStore.Backup b = SaveStore.backup(save, backups, "20261108-101010");
        File layout = new File(t, "layout.tsv");
        for (String version : new String[] {"3", "bad", "2\nlayout\t1"}) {
            write(layout, read(new File(backups, b.name + SaveStore.MANIFEST)).replace("layout\t2", "layout\t" + version));
            try { SaveStore.readManifest(layout); check(false, "invalid layout accepted: " + version); }
            catch (IOException expected) { n++; }
        }
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        SaveZip.write(b.dir, out);
        byte[] zip = out.toByteArray();
        archiveManifest(new File(t, "archiveManifest"));
        check(SaveZip.check(new ByteArrayInputStream(zip), b.dir) == null, "the zip reads back as the backup: " + SaveZip.check(new ByteArrayInputStream(zip), b.dir));
        File duplicate = new File(t, "duplicate.tsv");
        write(duplicate, read(new File(backups, b.name + SaveStore.MANIFEST)) + "d\tmain\n");
        try { SaveStore.readManifest(duplicate); check(false, "a repeated path overwrote the original row"); }
        catch (IOException expected) { n++; }
        // the zip's entries: the manifest and the backup folder
        List<String> names = new ArrayList<>();
        try (ZipInputStream z = new ZipInputStream(new ByteArrayInputStream(zip))) { for (ZipEntry e; (e = z.getNextEntry()) != null; ) names.add(e.getName()); }
        check(names.contains("20261108-101010.manifest.tsv") && names.contains("20261108-101010/main/user/slot0.bin") && names.contains("20261108-101010/device/device.bin")
                && names.contains("20261108-101010/main/empty/"), "zip entries " + names);
        File sizes = new File(t, "sizes.tsv");
        for (String size : new String[] {"bad", "-1", Long.toString(Long.MAX_VALUE)}) {
            write(sizes, read(new File(backups, b.name + SaveStore.MANIFEST)).replace("\t6\tmain/system.dat", "\t" + size + "\tmain/system.dat"));
            try { SaveStore.readManifest(sizes); check(false, "invalid file size accepted: " + size); }
            catch (IOException expected) { n++; }
        }
        // a changed byte, a missing file
        byte[] bad = zip(new String[][] {{"20261108-101010.manifest.tsv", read(new File(backups, "20261108-101010.manifest.tsv"))}, {"20261108-101010/main/user/slot0.bin", "slot zerO"}});
        String d = SaveZip.check(new ByteArrayInputStream(bad), b.dir);
        check(d != null, "a changed zip is caught: " + d);
        archiveSibling(new File(t, "archiveSibling"));
        check(SaveZip.check(new ByteArrayInputStream(zip(new String[][] {{"x/y", "z"}})), b.dir).contains("manifest"), "a zip without the manifest is caught");
        File legacy = new File(backups, "legacy");
        write(new File(legacy, "slot"), "old layout");
        SaveStore.Manifest m = SaveStore.scan(legacy);
        m.layout = 1;
        m.user = "1234567890abcdef1234567890abcdef";
        SaveStore.writeManifest(m, new File(backups, "legacy" + SaveStore.MANIFEST));
        check(SaveStore.userOf(SaveStore.source(legacy).manifest).equals(m.user), "legacy conversion keeps account identity");
        // import it into another save: unpacked, its manifest checked by SaveStore.source, restored
        File stage = new File(t, "rt/stage");
        SaveZip.unpack(new ByteArrayInputStream(zip), stage);
        File from = SaveZip.importRoot(stage);
        check(from.equals(new File(stage, "20261108-101010")), "a backup zip: its folder, beside its manifest " + from);
        File unexpected = new File(t, "unexpected");
        write(new File(unexpected, "main/slot"), "one");
        write(new File(unexpected, "extra"), "two");
        SaveStore.writeManifest(SaveStore.scan(unexpected), new File(t, "unexpected" + SaveStore.MANIFEST));
        try { SaveStore.source(unexpected); check(false, "unrecognized save content was silently dropped"); }
        catch (IOException expected) { n++; }
        File other = new File(t, "rt/other/040074A01BF12000");
        write(new File(other, "old.bin"), "old");
        check(SaveStore.refuseSource(new File(other + ".restore", "sub"), other) != null,
                "a staging subfolder cannot be its own restore source");
        SaveStore.Restored r = SaveStore.restore(from, other, new File(t, "rt/other-backups"), "20261108-111111");
        check(read(new File(other, "user/slot0.bin")).equals("slot zero") && !new File(other, "old.bin").exists() && read(new File(SaveStore.device(other), "device.bin")).equals("device"),
                "restored from the imported zip, with the device save");
        check(r.before != null && new File(r.before.dir, "main/old.bin").isFile(), "the save it replaced was backed up first");
        journalNames(new File(t, "journalNames"));
        // a damaged backup zip (the file changed, the manifest not): unpacked, then refused by SaveStore.source
        File stage2 = new File(t, "rt/stage2");
        SaveZip.unpack(new ByteArrayInputStream(bad), stage2);
        try {
            SaveStore.restore(SaveZip.importRoot(stage2), other, new File(t, "rt/other-backups"), "20261108-121212");
            check(false, "a damaged backup is restored");
        } catch (IOException e) {
            check(e.getMessage().contains("does not match its manifest") && read(new File(other, "user/slot0.bin")).equals("slot zero"), "a damaged backup is refused, the save unchanged: " + e.getMessage());
        }
        foreignTarget(new File(t, "foreignTarget"));
    }

    private static void journalNames(File t) throws IOException {
        for (String name : new String[] {".dm-keep", "sub/.dm-old-slot"}) {
            File root = new File(t, name), from = new File(root, "src"), dest = new File(root, "dest");
            write(new File(dest, "slot"), "original");
            write(new File(from, name), "new");
            try {
                SaveStore.restore(from, dest, new File(root, "bk"), "now");
                check(false, "restore accepted a reserved journal name: " + name);
            } catch (IOException expected) { n++; }
            check(new File(dest, "slot").isFile() && read(new File(dest, "slot")).equals("original")
                    && !SaveStore.pending(dest), "refuse before replacing the save: " + name);
        }
    }

    static void unpacking(File t) throws IOException {
        int k = 0;
        for (String bad : new String[] {"../evil", "a/../../evil", "/abs", "a\\b", "C:/x", "a//b", "./a"}) {
            File st = new File(t, "slip" + k++);
            String why = refused(zip(new String[][] {{"ok.txt", "1"}, {bad, "x"}}), st);
            check(why != null && why.contains("outside"), "zip slip refused: " + bad + " → " + why);
            check(!new File(t, "evil").exists(), "nothing written outside");
        }
        check(refused(zip(new String[][] {{"a/", "lost"}, {"a/file", "ok"}}), new File(t, "payload")) != null,
                "directory entries cannot carry uncounted data");
        check(refused(zip(new String[][] {}), new File(t, "empty")) != null, "an empty zip is refused");
        check(refused(zip(new String[][] {{"empty/"}}), new File(t, "dirs")) != null, "a zip of folders alone is not a save");
        File blank = new File(t, "blank"), dest = new File(t, "destination");
        blank.mkdirs();
        write(new File(dest, "slot"), "old");
        try { SaveStore.restore(blank, dest, new File(t, "bk"), "now"); check(false, "an empty restore was accepted"); }
        catch (IOException expected) { n++; }
        check(read(new File(dest, "slot")).equals("old") && !SaveStore.pending(dest), "empty restore leaves the live save alone");
        // plain save zips
        File s1 = new File(t, "plain1");
        SaveZip.unpack(new ByteArrayInputStream(zip(new String[][] {{"slot0.bin", "a"}, {"sub/x", "b"}})), s1);
        check(SaveZip.importRoot(s1).equals(s1), "files at the top: the zip is the save");
        File orphan = new File(t, "orphan");
        write(new File(orphan, "b" + SaveStore.MANIFEST), "missing folder");
        try { SaveZip.importRoot(orphan); check(false, "a lone manifest became the save"); }
        catch (IOException expected) { n++; }
        File many = new File(t, "many");
        write(new File(many, "b" + SaveStore.MANIFEST), "a");
        write(new File(many, "other" + SaveStore.MANIFEST), "b");
        try { SaveZip.importRoot(many); check(false, "multiple backups treated as one save"); }
        catch (IOException expected) { n++; }
        File s2 = new File(t, "plain2");
        SaveZip.unpack(new ByteArrayInputStream(zip(new String[][] {{"040074A01BF12000/slot0.bin", "a"}})), s2);
        check(SaveZip.importRoot(s2).equals(new File(s2, "040074A01BF12000")), "one top folder: that folder");
        File s3 = new File(t, "plain3");
        SaveZip.unpack(new ByteArrayInputStream(zip(new String[][] {{"040074A01BF12000/slot0.bin", "a"}, {"040074A01BF12000_device/d.bin", "d"}})), s3);
        File r3 = SaveZip.importRoot(s3);
        check(r3.equals(new File(s3, "040074A01BF12000")) && SaveStore.device(r3).isDirectory(), "a save and its device save: the save, the device save beside it");
        File pair = new File(t, "pair");
        write(new File(pair, "game/main/slot"), "one");
        write(new File(pair, "game_device/d"), "two");
        File paired = SaveZip.importRoot(pair);
        check(new File(paired, "main/slot").isFile() && new File(SaveStore.device(paired), "d").isFile(),
                "an explicit save/device pair takes precedence over a main subfolder");
        File s4 = new File(t, "plain4");
        SaveZip.unpack(new ByteArrayInputStream(zip(new String[][] {{"b/main/slot0.bin", "a"}, {"b/device/d.bin", "d"}})), s4);
        File r4 = SaveZip.importRoot(s4);
        check(read(new File(r4, "slot0.bin")).equals("a") && read(new File(SaveStore.device(r4), "d.bin")).equals("d"), "a backup folder without its manifest: main/ and device/ laid out as a save " + r4);
        File parts = new File(t, "parts");
        write(new File(parts, "main/slot"), "one");
        write(new File(parts, "device/d"), "two");
        File from = SaveZip.importRoot(parts);
        check(SaveStore.inside(from, parts) && SaveStore.inside(SaveStore.device(from), parts)
                && new File(SaveStore.device(from), "d").isFile(), "both unpacked parts stay under the staging cleanup root");
    }

    private static void incompleteSet(File t) throws IOException {
        for (String kind : new String[] {"truncated", "missing"}) {
            File root = new File(t, kind).getAbsoluteFile(), live = new File(root, "live"), stage = new File(root, "live.restore");
            write(new File(live, "slot"), "before");
            write(new File(stage, "slot"), "after");
            File other = SaveStore.device(live);
            String line = kind.equals("truncated") ? "broken" : other + "\t" + other + ".restore";
            write(SaveStore.setFile(live), live + "\t" + stage + "\n" + line + "\n");
            try { SaveStore.recover(live); }
            catch (IOException expected) { /* the set must remain intact */ }
            check(read(new File(live, "slot")).equals("before") && !SaveStore.marker(live, 1).exists()
                    && SaveStore.setFile(live).isFile(), "validate the entire restore set before writing any marker: " + kind);
        }
    }

    static final class G implements GameList.View {
        final String id, dir;
        G(String id, String dir) { this.id = id; this.dir = dir; }
        public String titleId() { return id; }
        public String gameDir() { return dir; }
        public long used() { return 0; }
    }

    private static void foreignTarget(File t) throws IOException {
        File live = new File(t, "live").getAbsoluteFile(), stage = new File(live + ".restore");
        File other = new File(t, "elsewhere").getAbsoluteFile();
        write(new File(live, "slot"), "before");
        write(new File(stage, "slot"), "after");
        write(new File(other + ".restore", "slot"), "other");
        write(SaveStore.setFile(live), live + "\t" + stage + "\n" + other + "\t" + other + ".restore\n");
        try { SaveStore.recover(live); check(false, "foreign target accepted"); }
        catch (IOException expected) { n++; }
        check(read(new File(live, "slot")).equals("before") && !SaveStore.marker(live, 1).exists()
                && SaveStore.setFile(live).isFile(), "no marker written before validating later targets");
    }

    static void gone() {
        check(GameFile.goneText("Game.nup").equals("The game file is gone: Game.nup. Pick it again, or remove the game."), "the gone sentence");
        check(GameFile.gone(false, true) && !GameFile.gone(true, true) && !GameFile.gone(false, false), "gone: not there where the app may read; unknown without access");
        check(GameFile.relinkProblem("040074A01BF12000", "DKB", "040074A01BF12000", "New.nup") == null, "the same title: relinked");
        check(GameFile.relinkProblem("040074A01BF12000", "DKB", "040074a01bf12000", "New.nup") == null, "title IDs in either case");
        check(GameFile.relinkProblem("040074A01BF12000", "DKB", "0400C3F00006E000", "Other.nup").contains("another game"), "another title: refused");
        check(GameFile.relinkProblem("040074A01BF12000", "DKB", null, "x").contains("not a game"), "no title: refused");
        List<G> l = List.of(new G("A", "/a/one.nup"), new G("A", "/a/two.nup"));
        check(GameFile.index(l, "/a/two.nup") == 1 && GameFile.index(l, "/a/three.nup") == -1, "the card to relink");
        // a remembered pack folder that is gone: the search's pack, else the app's packs/<id>; never the gone one
        String app = "/data/files/packs/A";
        check(GameFile.packFix("/sd/old-pack", true, null, app) == null, "a pack that is there: unchanged");
        check(GameFile.packFix("/sd/old-pack", false, app, app).equals(app), "gone: the app's pack the search found");
        check(GameFile.packFix("/sd/old-pack", false, "/sd/A-work/android-pack", app).equals("/sd/A-work/android-pack"), "gone: another pack the search found");
        check(GameFile.packFix("/sd/old-pack", false, null, app).equals(app), "gone, none found: the app's packs/<id>, where Prepare puts one");
        check(GameFile.packFix(app, false, null, app) == null && GameFile.packFix("/sd/old-pack", false, "/sd/old-pack", app).equals(app), "never the gone folder itself");
        // a picked save folder that is gone
        check(GameFile.saveGone("/sd/saves/A", false, true), "picked, not there: gone");
        check(!GameFile.saveGone("/sd/saves/A", true, true) && !GameFile.saveGone(null, false, true) && !GameFile.saveGone("/sd/saves/A", false, false),
                "there, not picked, or not to be told without access: not gone");
        check(GameFile.saveGoneText("A").equals("The save folder A is gone. Use the app's save, or pick the folder again."), "the save sentence");
    }
}
