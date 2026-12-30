package dev.peanuts.app;
// Settings › Library › Saves folder: the rules DefaultSaves acts on, without Android classes, so SavesFolderJvmTest (tests/test_save_folder.py)
// runs them on the JVM with SaveStore, SaveMigrate and UserSaveDirs: which save a game plays, when the folder is out of reach, and the checked copy.

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.util.Locale;
import java.util.Map;
import java.util.function.Supplier;
import java.util.regex.Pattern;

/**
 * One folder that holds every game's save (issue #1270): {@code <saves folder>/<TITLE ID>}, its device save ({@code _device}) and other users' saves
 * ({@code _user_<uid>}) beside it. A copy into it never goes over a save and never deletes the one it came from; a folder that is out of reach is said, never
 * replaced by the app's older copy or a new empty save.
 */
final class SavesFolder {
    private SavesFolder() {}

    private static final Pattern TITLE_ID = Pattern.compile("[0-9A-Fa-f]{16}");
    static final String STAGING = ".copying";

    /**
     * Which of the two plays (AppStorage.save): the saves folder's, unless the app's holds a save and the saves folder's holds none, so a save made before the
     * folder was set (or one not copied yet) is never hidden. A game that lives in the saves folder always plays the folder's (a folder that is gone stops the
     * start instead: AppStorage.saveFolderProblem). Any part counts: the main save, its device save, another user's save, or a swap into it that is unfinished
     */
    static File pick(File app, File def, boolean lives) {
        if (def == null || SaveStore.same(def, app)) return app;
        if (lives || holds(def)) return def;
        return holds(app) ? app : def;
    }

    /** Whether a game's save holds anything: its main save, its device save, another user's save, or an unfinished swap */
    static boolean holds(File save) {
        if (SaveMigrate.hasSave(save) || SaveStore.pending(save)) return true;
        for (File u : UserSaveDirs.others(save).values()) if (SaveStore.hasFiles(u)) return true;
        return false;
    }

    /** The time of the newest file of a game's save here, every user's and the device's; 0 for none. Another value later: the game was played in between */
    static long newest(File save) {
        long t = SaveCompare.newest(save);
        for (File u : UserSaveDirs.others(save).values()) t = Math.max(t, SaveCompare.newestIn(u));
        return t;
    }

    /** The title ID a folder in the saves folder belongs to (named the title ID alone), else null; a device or user save beside it is not one */
    static String idOf(String folder) {
        return TITLE_ID.matcher(folder).matches() ? folder.toUpperCase(Locale.ROOT) : null;
    }

    /** A game's folder in a saves folder root: &lt;root&gt;/&lt;TITLE ID&gt; */
    static File folderIn(File root, String id) { return new File(root, id.toUpperCase(Locale.ROOT)); }

    /**
     * Why a picked folder cannot be the saves folder, null when it can: it looks like one game's save folder, it overlaps with a games, builds or add-ons
     * folder, or it already holds game files (a &lt;TITLE ID&gt; folder with a .nup or pack/ would be copied in full when the game mounts its save).
     */
    static String refuse(String path, Iterable<String> gameDirs, Iterable<String> buildDirs, Iterable<String> addonDirs) {
        if (path == null || path.isEmpty()) return null;
        File f = new File(path);
        String n = f.getName();
        if (idOf(n) != null || n.endsWith(SaveStore.DEVICE_SUFFIX) || n.contains(SaveStore.USER_SUFFIX))
            return "That looks like one game's save folder. Pick the folder that should hold every game's save (an empty folder such as \"Switch saves\"): "
                    + "each game gets a folder of its own inside it.";
        String overlap = overlapReason(f, gameDirs, "games");
        if (overlap != null) return overlap;
        overlap = overlapReason(f, buildDirs, "builds");
        if (overlap != null) return overlap;
        overlap = overlapReason(f, addonDirs, "add-ons");
        if (overlap != null) return overlap;
        if (holdsGameFiles(f))
            return "This folder holds game files. Pick a separate folder for your saves (such as \"Switch saves\"): "
                    + "each game's save lives in a folder named after its title ID, and sharing a folder with games or builds would copy the game files when a save is mounted.";
        return null;
    }

    /**
     * Why a picked games, builds or add-ons folder cannot be added while a saves folder is set, null when it can: it is the saves folder itself or inside it,
     * so game or build files would sit inside the saves folder and be copied when a save is mounted.
     */
    static String refuseLibraryDir(String path, String kind, String saveDir) {
        if (path == null || path.isEmpty() || saveDir == null || saveDir.isEmpty()) return null;
        if (SaveStore.inside(new File(path), new File(saveDir)))
            return "This " + kind + " folder overlaps with your saves folder (" + saveDir + "). Pick a separate folder, or change Settings › Library › Saves folder first.";
        return null;
    }

    /** Why a game's save folder overlaps with the game's own file or folder (which would be copied on every save mount). */
    static String gameOverlap(File saveDir, File game) {
        if (saveDir == null || game == null) return null;
        if (SaveStore.inside(game, saveDir) || SaveStore.inside(saveDir, game))
            return "The save folder " + saveDir + " overlaps with the game files (" + game + "), so the game files are copied when the save is mounted. "
                    + "Pick a separate folder in Settings › Library › Saves folder, or in this game's Folders › Save folder.";
        return null;
    }

    private static String overlapReason(File saveRoot, Iterable<String> dirs, String kind) {
        if (dirs == null) return null;
        for (String d : dirs) {
            if (d == null || d.isEmpty()) continue;
            File other = new File(d);
            // Same folder as games/builds/add-ons, or a parent of it: <saveRoot>/<TITLE ID> can collide with a game folder.
            // A clean dedicated subfolder inside a games folder (e.g. ROMS/switch/saves) does not collide and is allowed unless it holds game files.
            if (SaveStore.inside(other, saveRoot))
                return "This folder overlaps with your " + kind + " folder (" + d + "). Pick a separate folder for your saves (such as \"Switch saves\"): "
                        + "each game's save lives in a folder named after its title ID, and sharing a folder with games or builds would copy the game files when a save is mounted.";
        }
        return null;
    }

    static boolean holdsGameFiles(File dir) {
        if (dir == null) return false;
        if (holdsTitleFiles(dir)) return true;
        File[] list = dir.listFiles();
        if (list == null) return false;
        for (File entry : list) {
            if (entry.isDirectory() && idOf(entry.getName()) != null && holdsTitleFiles(entry)) return true;
        }
        return false;
    }

    private static boolean holdsTitleFiles(File dir) {
        if (new File(dir, "pack.tsv").isFile() || new File(dir, "pack/pack.tsv").isFile()
                || new File(dir, "nsp-direct.tsv").isFile() || new File(dir, "direct/nsp-direct.tsv").isFile()
                || new File(dir, "base/exefs/main").isFile()) return true;
        File[] list = dir.listFiles();
        if (list == null) return false;
        for (File entry : list) {
            if (entry.isFile() && isGameFile(entry.getName())) return true;
            if (entry.isDirectory()) {
                String n = entry.getName();
                if (n.endsWith("-work") && n.length() == 21 && idOf(n.substring(0, 16)) != null) return true;
                if (n.startsWith("mod-") && new File(entry, "pack/pack.tsv").isFile()) return true;
            }
        }
        return false;
    }

    private static boolean isGameFile(String name) {
        String l = name.toLowerCase(Locale.ROOT);
        return l.endsWith(".nsp") || l.endsWith(".xci") || l.endsWith(".nsz") || l.endsWith(".xcz") || l.endsWith(".nup") || l.endsWith(".nx");
    }

    /**
     * Why the saves folder cannot be used now, null when it can (or none is set): the app lacks All files access for a folder outside its own storage, or the
     * folder is gone (an SD card that is out, a folder renamed or moved). One sentence for a game's start, the launcher's card, Turn off and Pick another
     */
    static String unreachable(String root, boolean allFiles, File appRoot) {
        if (root == null || root.isEmpty()) return null;
        File r = new File(root);
        if (!allFiles && !SaveStore.inside(r, appRoot))
            return "The saves folder " + root + " needs All files access, which the app does not have now. Allow it again in Settings › Library › Allow file access.";
        if (!r.isDirectory())
            return "The saves folder " + root + " cannot be reached: an SD card that is out, or a folder renamed or moved? Put it back where it was. "
                    + "If it is gone for good, Settings › Library › Saves folder › Turn off asks what to do.";
        return null;
    }

    /** Why a game that lives in the saves folder cannot play: its folder there is gone. Null when it is there, or the game does not live there (name: read only then) */
    static String gameGone(File root, String id, boolean lives, Supplier<String> name) {
        if (!lives) return null;
        File d = folderIn(root, id);
        if (d.isDirectory()) return null;
        return "The folder " + d.getName() + " in the saves folder " + root + " is gone, and " + name.get() + " played its save from there. "
                + "Was it moved, deleted, or removed by a sync app? Put it back.";
    }

    /**
     * A game's whole save into a new place, under both saves' locks: the other users' saves and the device save first, then the main save, whose appearing makes the
     * place this game's save. What a stop left of a commit or restore of from is finished first (SaveStore's journal), or the copy would be a mix of two saves with no
     * journal beside it. A journal that cannot be finished stops the copy, and so does one beside to, which would undo it at the next start. Each part gets its name only
     * once it is complete and checked (copyPart), so a copy that stopped leaves nothing that looks like a save, and the next try goes on. A part the new place
     * already holds must be the same one: another save there is never mixed with this one
     */
    static void copySave(File from, File to) throws IOException { copySave(from, to, false); }

    /** keepThere: the parts the place holds are the game's own newer ones and stay (a game's folder made again in the saves folder, DefaultSaves.refill); only what is missing is copied */
    static void copySave(File from, File to, boolean keepThere) throws IOException {
        try (SaveStore.Lock lf = SaveStore.lock(from); SaveStore.Lock lt = SaveStore.lock(to)) {
            if (insidePart(to, from)) throw new IOException(to + " is inside the save itself. Pick another folder");
            if (SaveStore.pending(to)) throw new IOException("an unfinished restore is beside " + to);   // also with keepThere: its folder is gone, and finishing it would make half a save
            SaveStore.recoverLocked(from);
            Map<File, File> parts = new java.util.LinkedHashMap<>();
            for (Map.Entry<String, File> u : UserSaveDirs.others(from).entrySet()) {
                SaveStore.recoverLocked(u.getValue());
                parts.put(u.getValue(), new File(to.getPath() + SaveStore.USER_SUFFIX + u.getKey()));
            }
            parts.put(SaveStore.device(from), SaveStore.device(to));
            parts.put(from, to);
            for (File u : UserSaveDirs.others(to).values()) {
                if (SaveStore.pending(u)) {   // the next start plays it over a copy
                    if (!keepThere) throw new IOException("an unfinished restore is beside " + u);
                    parts.values().remove(u);   // it is that user's, and finished at the start; the rest of the save does not wait for it
                }
                if (!keepThere && SaveStore.hasFiles(u) && !parts.containsValue(u)) throw new IOException(u + " holds another save. Pick another folder");
            }
            if (!keepThere) for (Map.Entry<File, File> p : parts.entrySet())
                if (SaveStore.hasFiles(p.getValue()) && (!SaveStore.hasFiles(p.getKey()) || SaveStore.scan(p.getKey()).diff(SaveStore.scan(p.getValue())) != null))
                    throw new IOException(p.getValue() + " holds another save. Pick another folder");
            for (Map.Entry<File, File> p : parts.entrySet()) copyPart(p.getKey(), p.getValue());
        }
    }

    /** Whether a folder is one of a save's parts (the main save, the device save, another user's) or lies in one: a copy into it would run into itself, or into the save that plays */
    static boolean insidePart(File dir, File save) {
        if (SaveStore.inside(dir, save) || SaveStore.inside(dir, SaveStore.device(save))) return true;
        for (File u : UserSaveDirs.others(save).values()) if (SaveStore.inside(dir, u)) return true;
        return false;
    }

    /** One part into place through a staging folder beside it; a part with no file is skipped, and so is a target part that holds a file already */
    static void copyPart(File from, File to) throws IOException {
        if (!SaveStore.hasFiles(from) || SaveStore.hasFiles(to)) return;
        File parent = to.getAbsoluteFile().getParentFile();
        if (parent == null || !parent.isDirectory() && !parent.mkdirs()) throw new IOException("cannot create " + parent);
        File stage = new File(parent, "." + to.getName() + STAGING);
        SaveStore.deleteTree(stage);   // this copy's own staging folder, left by one that stopped
        long[] want = new long[2], got = new long[2];
        copyTree(from, stage, want);
        count(stage, got);
        if (want[0] != got[0] || want[1] != got[1]) throw new IOException("the copy of " + from + " does not match it (" + got[0] + " of " + want[0] + " files)");
        String diff = SaveStore.scan(from).diff(SaveStore.scan(stage));   // every file's SHA-256 as well, as a backup is checked: a short read keeps the size of nothing
        if (diff != null) throw new IOException("the copy of " + from + " does not match it (" + diff + ")");
        if (to.exists() && !deleteEmpty(to)) throw new IOException(to + " is in the way");
        if (!stage.renameTo(to)) throw new IOException("cannot rename " + stage + " to " + to);
        SaveStore.dirSync(to);
    }

    /** Copies a tree, counting files and bytes; no attributes (FUSE /sdcard has no xattrs), but each file keeps its time (shown in the question: DefaultSaves.ask) */
    private static void copyTree(File from, File to, long[] n) throws IOException {
        if (Files.isSymbolicLink(from.toPath())) return;
        if (from.isDirectory()) {
            if (!to.isDirectory() && !to.mkdirs()) throw new IOException("cannot create " + to);
            File[] l = from.listFiles();
            if (l == null) throw new IOException("cannot list " + from);
            for (File f : l) copyTree(f, new File(to, f.getName()), n);
        } else {
            SaveStore.copyTree(from, to);   // on the storage before the rename gives the copy its name
            to.setLastModified(from.lastModified());   // a filesystem that refuses keeps the copy's time
            n[0]++; n[1] += from.length();
        }
    }

    private static void count(File d, long[] n) throws IOException {
        File[] l = d.listFiles();
        if (l == null) throw new IOException("cannot list " + d);
        for (File f : l) { if (f.isDirectory()) count(f, n); else { n[0]++; n[1] += f.length(); } }
    }

    /** Removes a tree of empty folders; false when a file is anywhere in it (then nothing more is removed) */
    private static boolean deleteEmpty(File d) {
        if (!d.isDirectory()) return false;
        File[] l = d.listFiles();
        if (l != null) for (File f : l) if (!deleteEmpty(f)) return false;
        return d.delete();
    }
}
