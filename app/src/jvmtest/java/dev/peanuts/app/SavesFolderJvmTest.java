// The saves folder's rules (SavesFolder) on the JVM, run by tests/test_save_folder.py with SaveStore, SaveMigrate and UserSaveDirs.
package dev.peanuts.app;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.function.Supplier;

/**
 * Which save a game plays with a saves folder set, an older layout's save going into it, a folder or a game's folder in it out of reach, and the checked copy
 * that never goes over a save. Prints "PASS" and the number of checks.
 */
public final class SavesFolderJvmTest {
    private static int checks;
    private static final String UID = "0123456789abcdef0123456789abcdef";

    private static void check(boolean ok, String what) {
        checks++;
        if (!ok) throw new AssertionError(what);
    }

    public static void main(String[] args) throws Exception {
        File t = Files.createTempDirectory("savesfolder").toFile();
        try {
            File appRoot = new File(t, "Android/data/app/files"), saves = new File(appRoot, "saves"), root = new File(t, "Switch saves");
            if (!root.mkdirs() || !saves.mkdirs()) throw new IOException("cannot create the test folders");
            pathChoice(saves, root);
            migration(t, saves, root);
            outOfReach(t, appRoot, root);
            copies(saves, root);
            stopped(saves, root);
            overlaps(t, root);
            insideParts(saves);
        } finally {
            SaveStore.deleteTree(t);
        }
        System.out.println("PASS " + checks);
    }

    /** AppStorage.save's choice between the app's save and the saves folder's */
    private static void pathChoice(File saves, File root) throws IOException {
        String id = "0100152000022000";
        File app = new File(saves, id), def = SavesFolder.folderIn(root, id.toLowerCase(java.util.Locale.ROOT));
        check(def.getName().equals(id), "a game's folder is its title ID in capitals: " + def.getName());
        check(SavesFolder.idOf("0100152000022000") != null && SavesFolder.idOf(id + "_device") == null && SavesFolder.idOf(id + "_user_" + UID) == null,
                "only a title ID folder is a game's folder");
        check(SavesFolder.pick(app, null, false) == app, "no saves folder: the app's save");
        check(SavesFolder.pick(app, def, false) == def, "no save anywhere: a new save starts in the saves folder");
        write(new File(app, "userdata.dat"), "app", 1_700_000_000_000L);
        check(SavesFolder.pick(app, def, false) == app, "a save made before the folder was set, not copied yet, is never hidden");
        check(SavesFolder.pick(app, def, true) == def, "a game that lives in the saves folder plays it, never the app's older copy, even with its folder gone");
        write(new File(def.getPath() + SaveStore.USER_SUFFIX + UID, "userdata.dat"), "second user", 1_700_000_000_000L);
        check(SavesFolder.holds(def) && SavesFolder.pick(app, def, false) == def, "another user's save there counts");
        File dev = new File(root, "0100000000010000");
        write(new File(SaveStore.device(dev), "device.dat"), "device", 1_700_000_000_000L);
        check(SavesFolder.holds(dev), "a device save alone counts");
        check(SavesFolder.pick(app, app, false) == app, "the same folder twice: the app's");
    }

    /** A 0.1.x save beside the game, with the saves folder set: the game's next start copies it straight into the folder (GameActivity.defaultSave) */
    private static void migration(File t, File saves, File root) throws IOException {
        String id = "01006BB00C6F0000";
        File old = new File(t, "Games/switch/saves/" + id), app = new File(saves, id), def = SavesFolder.folderIn(root, id);
        write(new File(old, "File1.bin"), "the old version's save", 1_690_000_000_000L);
        write(new File(SaveStore.device(old), "device.bin"), "its device save", 1_690_000_000_000L);
        File target = SavesFolder.pick(app, def, false);
        check(target == def, "with no save in the app or the folder, the start plays the saves folder");
        check(SaveMigrate.needed(old, target), "the old save is waiting to be copied into the saves folder");
        SaveMigrate.Result r = SaveMigrate.migrate(old, target);
        check(r.state == SaveMigrate.State.COPIED, "copied: " + r);
        check(SaveStore.scan(old).diff(SaveStore.scan(def)) == null && SaveStore.scan(SaveStore.device(old)).diff(SaveStore.scan(SaveStore.device(def))) == null,
                "the save and its device save are in the saves folder, file for file");
        check(new File(old, "File1.bin").isFile() && new File(SaveStore.device(old), "device.bin").isFile(), "the old folder is kept as it was");
        check(!SaveStore.hasFiles(app), "nothing went into the app's storage");
        check(SavesFolder.pick(app, def, false) == def, "the next start plays the saves folder");
        check(SaveMigrate.migrate(old, def).state == SaveMigrate.State.APP_HAS_SAVE, "copied once only");
    }

    /** The folder or one game's folder in it out of reach: a sentence, never the app's older copy */
    private static void outOfReach(File t, File appRoot, File root) throws IOException {
        check(SavesFolder.unreachable(null, false, appRoot) == null && SavesFolder.unreachable("", false, appRoot) == null, "no saves folder: nothing to say");
        check(SavesFolder.unreachable(root.getPath(), true, appRoot) == null, "the folder there, with All files access");
        String s = SavesFolder.unreachable(root.getPath(), false, appRoot);
        check(s != null && s.contains("All files access"), "All files access gone: " + s);
        File own = new File(appRoot, "my saves");
        if (!own.mkdirs()) throw new IOException("cannot create " + own);
        if (File.separatorChar == '/')   // SaveStore.inside compares with '/', as on Android
            check(SavesFolder.unreachable(own.getPath(), false, appRoot) == null, "a folder in the app's own storage needs no access");
        String sd = new File(t, "SD card/Switch saves").getPath();
        s = SavesFolder.unreachable(sd, true, appRoot);
        check(s != null && s.contains("cannot be reached") && s.contains(sd), "the folder gone (an SD card out): " + s);

        Supplier<String> unread = () -> { throw new AssertionError("the name is read only for the sentence"); };
        check(SavesFolder.gameGone(root, "01006BB00C6F0000", true, unread) == null, "a game whose folder is there (the save migrated above)");
        check(SavesFolder.gameGone(root, "0100F43008C44000", false, unread) == null, "a game that never lived in the folder plays as before");
        s = SavesFolder.gameGone(root, "0100f43008c44000", true, () -> "Some Game");
        check(s != null && s.contains("0100F43008C44000") && s.contains("Some Game") && s.contains("Put it back"), "a game's folder gone: " + s);
    }

    /** The copy into the new place: staged, checked, renamed; never over a save, the source kept */
    private static void copies(File saves, File root) throws IOException {
        String id = "0100A3D008C5C000";
        File src = new File(saves, id), dst = SavesFolder.folderIn(root, id), user = new File(src.getPath() + SaveStore.USER_SUFFIX + UID);
        long when = 1_700_000_123_000L;
        write(new File(src, "save/slot1.bin"), "slot 1", when);
        write(new File(src, "save/slot2.bin"), "slot 2, longer", when + 1000);
        write(new File(SaveStore.device(src), "device.bin"), "device", when);
        write(new File(user, "userdata.dat"), "second user", when);
        File leftover = new File(root, "." + id + SavesFolder.STAGING);
        write(new File(leftover, "half.bin"), "a copy that stopped", when);

        SavesFolder.copySave(src, dst);
        check(SaveStore.scan(src).diff(SaveStore.scan(dst)) == null, "the main save, file for file");
        check(SaveStore.scan(SaveStore.device(src)).diff(SaveStore.scan(SaveStore.device(dst))) == null, "the device save beside it");
        check(SaveStore.scan(user).diff(SaveStore.scan(new File(dst.getPath() + SaveStore.USER_SUFFIX + UID))) == null, "the other user's save beside it");
        check(new File(dst, "save/slot2.bin").lastModified() == when + 1000, "each file keeps its time");
        check(SavesFolder.newest(src) == when + 1000 && SavesFolder.newest(dst) == when + 1000, "the newest file's time, the same in the copy");
        write(new File(user, "userdata.dat"), "second user", when + 2000);
        check(SavesFolder.newest(src) == when + 2000, "another user played meanwhile");
        write(new File(user, "userdata.dat"), "second user", when);
        check(!leftover.exists(), "a staging folder a stopped copy left is cleared");
        String[] names = root.list();
        boolean staging = false;
        if (names != null) for (String n : names) staging |= n.endsWith(SavesFolder.STAGING);
        check(!staging, "no staging folder stays");
        check(new File(src, "save/slot1.bin").isFile() && SaveStore.hasFiles(user), "the source stays as it was");

        write(new File(src, "save/slot1.bin"), "played on in the app", when + 5000);
        SavesFolder.copyPart(src, dst);
        check(read(new File(dst, "save/slot1.bin")).equals("slot 1"), "never a copy over a save: two different saves are asked about (DefaultSaves.ask)");

        // Copy and use (Folders): the whole save, and a try after one that stopped
        File picked = new File(t(root), "picked");
        if (!picked.mkdirs()) throw new IOException("cannot create " + picked);
        write(new File(t(root), ".picked" + SavesFolder.STAGING + "/save/slot1.bin"), "half", when);
        SavesFolder.copyPart(SaveStore.device(src), SaveStore.device(picked));   // the first try got this far
        check(picked.isDirectory() && picked.list().length == 0, "a copy that stopped leaves the picked folder empty: the next try asks and copies again");
        SavesFolder.copySave(src, picked);
        check(SaveStore.scan(src).diff(SaveStore.scan(picked)) == null && SaveStore.scan(SaveStore.device(src)).diff(SaveStore.scan(SaveStore.device(picked))) == null
                && SaveStore.scan(user).diff(SaveStore.scan(new File(picked.getPath() + SaveStore.USER_SUFFIX + UID))) == null, "the main save, the device save and the other user's");
        SavesFolder.copySave(src, picked);   // all there already: nothing to do
        // a game's folder gone from the saves folder, another user's save beside it played since: that one stays, the main save comes back (refill)
        File gone = new File(t(root), "gone"), goneUser = new File(gone.getPath() + SaveStore.USER_SUFFIX + UID);
        write(new File(goneUser, "newer.bin"), "played since", when);
        SavesFolder.copySave(src, gone, true);
        check(SaveStore.scan(src).diff(SaveStore.scan(gone)) == null && read(new File(goneUser, "newer.bin")).equals("played since") && !new File(goneUser, "save").exists(), "what is there stays, what is missing comes");
        SaveStore.deleteTree(gone);   // gone again, and now that user's restore was stopped: it does not hold up the main save
        write(SaveStore.marker(goneUser, 2), goneUser.getAbsolutePath() + ".new", when);
        SavesFolder.copySave(src, gone, true);
        check(SaveStore.scan(src).diff(SaveStore.scan(gone)) == null && SaveStore.pending(goneUser) && read(new File(goneUser, "newer.bin")).equals("played since"), "the other user's restore is left to the start");
        if (!SaveStore.marker(goneUser, 2).delete()) throw new IOException("cannot delete the marker");
        File other = new File(t(root), "other-user");
        write(new File(other.getPath() + SaveStore.USER_SUFFIX + UID.replace('a', 'b').replace('1', '2') + "/x.bin"), "someone's", when);
        String refusal = null;
        try { SavesFolder.copySave(new File(t(root), "gone"), other); } catch (IOException e) { refusal = e.getMessage(); }
        check(refusal != null && !SaveStore.hasFiles(other), "a user's save that is only in the new place would become that user's: refused");
        File taken = new File(t(root), "taken");
        write(new File(SaveStore.device(taken), "ghost.bin"), "another game's", when);
        String no = null;
        try { SavesFolder.copySave(src, taken); } catch (IOException e) { no = e.getMessage(); }
        check(no != null && no.contains("holds another save") && !SaveStore.hasFiles(taken), "another save's part in the new place: nothing is copied");

        File empty = SavesFolder.folderIn(root, "0100000000020000");
        if (!new File(empty, "sub").mkdirs()) throw new IOException("cannot create " + empty);
        File src2 = new File(saves, "0100000000020000");
        write(new File(src2, "a.bin"), "a", when);
        SavesFolder.copyPart(src2, empty);
        check(read(new File(empty, "a.bin")).equals("a") && !new File(empty, "sub").exists(), "empty folders in the way are taken, a save is not");
    }

    /** A folder in any part of the save is no place for its copy (Folders.savePicked) */
    private static void insideParts(File saves) {
        File src = new File(saves, "0100A3D008C5C000"), user = new File(src.getPath() + SaveStore.USER_SUFFIX + UID);   // copies made them
        check(SavesFolder.insidePart(new File(src, "in/it"), src) && SavesFolder.insidePart(new File(SaveStore.device(src), "in"), src) && SavesFolder.insidePart(user, src), "in a part, or a part itself");
        check(!SavesFolder.insidePart(new File(src.getPath() + "2"), src) && !SavesFolder.insidePart(saves, src), "beside it, or around it");
    }

    /** A folder of its own beside the test's saves folder */
    private static File t(File root) { return new File(root.getParentFile(), "copy-and-use"); }

    /** A save whose commit or restore was stopped part way (index.bin new, data.bin still in the copy): finished before it is copied, never copied as a mix */
    private static void stopped(File saves, File root) throws IOException {
        long when = 1_700_000_000_000L;
        File src = new File(saves, "0100000000030000"), user = new File(src.getPath() + SaveStore.USER_SUFFIX + UID), dst = SavesFolder.folderIn(root, src.getName());
        for (File part : new File[] {src, user}) {
            File next = new File(part.getPath() + ".new");
            write(new File(part, "data.bin"), "old", when);
            write(new File(part, "index.bin"), "new", when);
            write(new File(next, "data.bin"), "new", when);
            write(SaveStore.marker(part, 2), next.getAbsolutePath(), when);
        }
        SavesFolder.copySave(src, dst);
        for (File part : new File[] {src, user, dst, new File(dst.getPath() + SaveStore.USER_SUFFIX + UID)})
            check(read(new File(part, "data.bin")).equals("new") && read(new File(part, "index.bin")).equals("new") && !SaveStore.pending(part), "one whole save in " + part.getName());

        File bad = new File(saves, "0100000000040000"), to = SavesFolder.folderIn(root, bad.getName());
        write(new File(bad, "data.bin"), "old", when);
        write(SaveStore.marker(bad, 1), new File(bad.getPath() + ".new").getAbsolutePath(), when);   // its copy is gone: SaveStore refuses to finish it
        boolean refused = false;
        try { SavesFolder.copySave(bad, to); } catch (IOException e) { refused = true; }
        check(refused && !to.exists(), "a journal that cannot be finished: nothing copied");

        File good = new File(saves, "0100000000060000"), left = SavesFolder.folderIn(root, good.getName());
        write(new File(good, "data.bin"), "mine", when);
        write(new File(left.getPath() + ".new/data.bin"), "stale", when);
        write(SaveStore.marker(left, 2), left.getAbsolutePath() + ".new", when);
        refused = false;
        try { SavesFolder.copySave(good, left); } catch (IOException e) { refused = true; }
        check(refused && !left.exists(), "a journal beside the new place would undo the copy: nothing copied");

        File busy = new File(saves, "0100000000050000"), there = SavesFolder.folderIn(root, busy.getName());
        write(new File(busy, "data.bin"), "played now", when);
        refused = false;
        try (SaveStore.Lock l = SaveStore.lock(busy)) { SavesFolder.copySave(busy, there); } catch (IOException e) { refused = true; }
        check(refused && !there.exists(), "a running game's save is not copied");
    }

    /** A saves folder must not overlap a games/builds/add-ons folder or hold game dumps */
    private static void overlaps(File t, File cleanRoot) throws IOException {
        File roms = new File(t, "ROMS/switch"), gameDir = new File(roms, "01007EF00011E000"), nup = new File(gameDir, "BotW.nup"), pack = new File(gameDir, "pack");
        write(nup, "nup", 1_700_000_000_000L);
        write(new File(pack, "pack.tsv"), "id\t01007EF00011E000\n", 1_700_000_000_000L);
        check(SavesFolder.refuse(cleanRoot.getPath(), java.util.Collections.singletonList(roms.getPath()), null, null) == null,
                "a separate saves folder is allowed");
        check(SavesFolder.refuse(new File(roms, "saves").getPath(), java.util.Collections.singletonList(roms.getPath()), null, null) == null,
                "a clean saves subfolder inside games is allowed");
        String same = SavesFolder.refuse(roms.getPath(), java.util.Collections.singletonList(roms.getPath()), null, null);
        check(same != null && same.contains("games folder"), "same folder as games refused: " + same);
        String parent = SavesFolder.refuse(roms.getParentFile().getPath(), java.util.Collections.singletonList(roms.getPath()), null, null);
        check(parent != null && parent.contains("games folder"), "parent of games folder refused: " + parent);
        String dumps = SavesFolder.refuse(roms.getPath(), null, null, null);
        check(dumps != null && dumps.contains("game files"), "folder holding <TITLE ID>/*.nup refused even without gameDirs: " + dumps);
        String packRefuse = SavesFolder.refuse(pack.getPath(), null, null, null);
        check(packRefuse != null && packRefuse.contains("game files"), "pack folder refused: " + packRefuse);
        String ov = SavesFolder.gameOverlap(gameDir, nup);
        check(ov != null && ov.contains("overlaps with the game files"), "save dir holding game .nup refused at launch: " + ov);
        String packOv = SavesFolder.gameOverlap(gameDir, pack);
        check(packOv != null && packOv.contains("overlaps with the game files"), "save dir holding pack/ refused at launch: " + packOv);
        check(SavesFolder.gameOverlap(SavesFolder.folderIn(cleanRoot, "01007EF00011E000"), nup) == null, "separate save dir allowed at launch");

        // Direct-NSP, modded build pack, <TITLE ID>-work, and extracted dump layouts are detected too
        File directRoot = new File(t, "direct-root"), directTitle = new File(directRoot, "01005A20190A6000");
        write(new File(directTitle, "direct/nsp-direct.tsv"), "format\t1\n", 1_700_000_000_000L);
        check(SavesFolder.holdsGameFiles(directRoot), "root holding <TITLE ID>/direct/nsp-direct.tsv detected");
        check(SavesFolder.holdsGameFiles(directTitle), "title dir holding direct/nsp-direct.tsv detected");
        check(SavesFolder.holdsGameFiles(new File(directTitle, "direct")), "direct/ holding nsp-direct.tsv detected");

        File modRoot = new File(t, "mod-root"), modTitle = new File(modRoot, "01007EF00011E000");
        write(new File(modTitle, "mod-deadbeef/pack/pack.tsv"), "id\t01007EF00011E000\n", 1_700_000_000_000L);
        check(SavesFolder.holdsGameFiles(modRoot), "root holding <TITLE ID>/mod-*/pack/pack.tsv detected");
        check(SavesFolder.holdsGameFiles(modTitle), "title dir holding mod-*/pack/pack.tsv detected");

        File workRoot = new File(t, "work-root"), workTitle = new File(workRoot, "01006BE029808000");
        if (!new File(workTitle, "01006BE029808000-work").mkdirs()) throw new IOException("mkdir work");
        check(SavesFolder.holdsGameFiles(workRoot), "root holding <TITLE ID>/<TITLE ID>-work detected");
        check(SavesFolder.holdsGameFiles(workTitle), "title dir holding <TITLE ID>-work detected");

        File dumpRoot = new File(t, "dump-root"), dumpTitle = new File(dumpRoot, "0100152000022000");
        write(new File(dumpTitle, "base/exefs/main"), "nso", 1_700_000_000_000L);
        check(SavesFolder.holdsGameFiles(dumpRoot), "root holding <TITLE ID>/base/exefs/main detected");
        check(SavesFolder.holdsGameFiles(dumpTitle), "title dir holding base/exefs/main detected");

        // Clean save folder with normal Switch save files is not falsely flagged
        check(!SavesFolder.holdsGameFiles(cleanRoot), "clean saves root is not flagged");

        // Reverse order: adding a games/builds/add-ons folder equal to or inside an existing saves folder is refused
        String libSame = SavesFolder.refuseLibraryDir(cleanRoot.getPath(), "games", cleanRoot.getPath());
        check(libSame != null && libSame.contains("overlaps with your saves folder"), "games dir equal to saves dir refused: " + libSame);
        String libChild = SavesFolder.refuseLibraryDir(new File(cleanRoot, "roms").getPath(), "builds", cleanRoot.getPath());
        check(libChild != null && libChild.contains("overlaps with your saves folder"), "builds dir inside saves dir refused: " + libChild);
        check(SavesFolder.refuseLibraryDir(roms.getPath(), "games", cleanRoot.getPath()) == null, "separate games dir allowed");
        check(SavesFolder.refuseLibraryDir(roms.getPath(), "games", new File(roms, "saves").getPath()) == null, "parent games dir with clean saves subfolder allowed");
    }

    private static void write(File f, String s, long time) throws IOException {
        File p = f.getParentFile();
        if (p != null && !p.isDirectory() && !p.mkdirs()) throw new IOException("cannot create " + p);
        try (FileOutputStream o = new FileOutputStream(f)) { o.write(s.getBytes(StandardCharsets.UTF_8)); }
        if (!f.setLastModified(time)) throw new IOException("cannot set the time of " + f);
    }

    private static String read(File f) throws IOException { return new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8); }
}
