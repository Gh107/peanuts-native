package dev.peanuts.app;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;

/**
 * A folder of a step's outputs that the tool writes in place, on shared storage, and that counts as complete only once its marker file is there
 * (ONDEVICE.md "The job model"). The marker is written last, after every output is synced; it is deleted first, before anything else in the folder is
 * deleted or written again. So a kill or a reboot at any point leaves either a folder without the marker (redone) or every output on the disk with it.
 *
 * Why not a temporary folder renamed into place: on Android 11 and later a folder renamed under /storage/emulated goes through MediaProvider
 * (renameForFuse, renameDirectoryUncheckedForFuse), which moves the database row of every indexed file in it in one transaction and answers EPERM when
 * one of them does not move exactly one row; a file's rename falls back for an app with all files access. A user's device refused the split's
 * split.tmp -> split with EPERM (BananaNative issue #1; which row did not move is not known). Only files are renamed here (the marker), as job.json is.
 */
final class Outputs {
    static final String MARKER = "complete-dlc";
    private static final String LEGACY_MARKER = "complete";   // only direct NSP/XCI splits included DLC before this marker

    private Outputs() {}

    /** Whether the folder's outputs were all written and synced (its marker is there) */
    static boolean complete(File dir) { return complete(dir, false); }

    static boolean complete(File dir, boolean acceptLegacy) {
        return new File(dir, MARKER).isFile() || (acceptLegacy && new File(dir, LEGACY_MARKER).isFile());
    }

    /** Empties the folder for a new run of its tool (the marker goes first), and makes it */
    static void begin(File dir) throws IOException {
        delete(dir);
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("cannot make " + dir);
    }

    /** Syncs every output to the disk, then writes the marker: to a temporary name, synced, then renamed (a file's rename) */
    static void finish(File dir) throws IOException {
        syncTree(dir);
        File m = new File(dir, MARKER), tmp = new File(dir, MARKER + ".tmp");
        try (FileOutputStream out = new FileOutputStream(tmp)) {
            out.write("complete\n".getBytes(StandardCharsets.UTF_8));
            out.getFD().sync();
        }
        Files.move(tmp.toPath(), m.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
    }

    /** Deletes the folder: its marker first (an error when it stays), then the rest */
    static void delete(File dir) throws IOException {
        removeMarker(dir, MARKER);
        removeMarker(dir, LEGACY_MARKER);
        deleteTree(dir);
    }

    private static void removeMarker(File dir, String name) throws IOException {
        File m = new File(dir, name);
        if (m.exists() && !m.delete()) throw new IOException("cannot delete " + m);
    }

    /** Syncs every file under f to the disk */
    static void syncTree(File f) throws IOException {
        File[] kids = Files.isSymbolicLink(f.toPath()) ? null : f.listFiles();
        if (kids != null) for (File k : kids) {
            if (k.isDirectory()) syncTree(k);
            else try (java.nio.channels.FileChannel ch = java.nio.channels.FileChannel.open(k.toPath(), java.nio.file.StandardOpenOption.WRITE)) { ch.force(true); }
        }
    }

    // ---- Outputs of a step recorded done (ONDEVICE.md "The job model", Outputs that went) ----
    // job.json lives beside the dump on shared storage and outlives the app; the pack it writes (the app's files/packs/<id>) goes when the app is uninstalled.
    // So a step recorded done is checked against its outputs before a later step uses them, and run again when they went.

    /** The rewrite step's outputs in the pack folder, per module: its rewritten code, its layout (the host stops without it, #2080) and its key, which pack_android.py writes last */
    static final String CODE = ".patched.bin", CODE_LAYOUT = ".fixups.tsv", CODE_KEY = ".android.key";

    private static boolean whole(File pack, String m) {
        return new File(pack, m + CODE).isFile() && new File(pack, m + CODE_LAYOUT).isFile() && new File(pack, m + CODE_KEY).isFile();
    }

    /** The modules whose rewrite finished in the pack folder (each with its code, layout and key), sorted; empty when none */
    static java.util.List<String> codeModules(File pack) {
        java.util.List<String> out = new java.util.ArrayList<>();
        String[] l = pack.list();
        if (l != null) for (String f : l)
            if (f.endsWith(CODE_KEY) && whole(pack, f.substring(0, f.length() - CODE_KEY.length()))) out.add(f.substring(0, f.length() - CODE_KEY.length()));
        java.util.Collections.sort(out);
        return out;
    }

    /**
     * Deletes the keys, a variant's too, of the modules whose code lacks a rule of this app's rewriter (PackCheck.lacksRule), as the rewrite step starts; → those
     * modules. Such a key is the current one, so scripts/pack_android.py, which rewrites when the Rust rewriter cannot, would keep the module and the app ask for ever
     */
    static java.util.List<String> dropKeys(File pack, java.util.function.Predicate<String> lacks) throws IOException {
        java.util.List<String> out = new java.util.ArrayList<>();
        File[] in = pack.listFiles(File::isDirectory);
        for (String m : codeModules(pack)) {
            if (!lacks.test(m)) continue;
            if (in != null) for (File variant : in) Files.deleteIfExists(new File(variant, m + CODE_KEY).toPath());
            Files.deleteIfExists(new File(pack, m + CODE_KEY).toPath());
            out.add(m);
        }
        return out;
    }

    /** Whether the pack folder holds the rewritten code of every module named (pack_android.py --keep-code needs each one's code, layout and key); false for none named */
    static boolean codeComplete(File pack, java.util.List<String> modules) {
        if (modules == null || modules.isEmpty()) return false;
        for (String m : modules) if (!whole(pack, m)) return false;
        return true;
    }

    /** Whether a folder of shader libraries (the shaders step's ondevice/lib, or a pack's shaders/) holds the library of chain version v (v-&lt;V&gt;/dmsh_vk.lib) */
    static boolean libraryComplete(File cache, String v) { return new File(new File(cache, "v-" + v), "dmsh_vk.lib").isFile(); }

    /**
     * The steps to run again because outputs went: step i is when it is recorded done, its outputs are not there (present[i] false), and a step that uses
     * them (uses[i]) is not done yet; then every step that uses it goes too (it was made from what went). A step whose users are all done needs nothing more of
     * its outputs (a finished job deletes its working files).
     */
    static boolean[] redo(boolean[] done, boolean[] present, int[][] uses) {
        int n = done.length;
        boolean[] r = new boolean[n];
        for (int i = 0; i < n; i++) {
            if (!done[i] || present[i] || uses[i] == null) continue;
            for (int u : uses[i]) if (!done[u]) { r[i] = true; break; }
        }
        for (boolean more = true; more; ) {   // the users of a step run again, and theirs
            more = false;
            for (int i = 0; i < n; i++) if (r[i] && uses[i] != null) for (int u : uses[i]) if (done[u] && !r[u]) { r[u] = true; more = true; }
        }
        return r;
    }

    /** Deletes a folder and what is in it (a link goes, never what it points to); a marker of these outputs in a folder goes before the rest of it */
    /**
     * The shaders step's results (vk_android_build.py DMSH_VK_RESULTS: a file a shader, kept across pauses, kills and reboots until the job is done) of the job in
     * jobDir: own/xlate/&lt;title ID&gt;, own the app's own storage (getNoBackupFilesDir), as the split's kept scan results. Beside the job on shared storage each file
     * was written, synced and renamed through FUSE, and MediaProvider took each new name, in one folder that grew to the profile's whole count: Mario Tennis
     * Fever's 35,045 took over two hours on an Odin 3, its cores mostly idle. A job an earlier app began with its results beside it (jobDir/xlate) finishes there
     */
    static File results(File jobDir, File own, String titleId) {
        File old = new File(jobDir, "xlate");
        return old.isDirectory() ? old : new File(own, "xlate/" + titleId);
    }

    /** Every folder results() may have used for the job: what goes when the results are no longer needed or are made again */
    static java.util.List<File> resultFolders(File jobDir, File own, String titleId) {
        return java.util.Arrays.asList(new File(jobDir, "xlate"), new File(own, "xlate/" + titleId));
    }

    static void deleteTree(File f) {
        if (!Files.isSymbolicLink(f.toPath())) {
            new File(f, MARKER).delete();
            new File(f, LEGACY_MARKER).delete();
        }
        File[] kids = Files.isSymbolicLink(f.toPath()) ? null : f.listFiles();
        if (kids != null) for (File k : kids) {
            if (k.isDirectory()) deleteTree(k);
            else k.delete();
        }
        f.delete();
    }
}
