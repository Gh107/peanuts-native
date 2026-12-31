package dev.peanuts.app;

import android.content.Context;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Public bridge allowing {@code dev.peanuts.cloud} to inspect, export, and atomically import game saves through
 * Peanuts' existing {@link SaveStore}, {@link SaveZip}, {@link SaveUi}, and {@link UserSaves} safety machinery.
 */
public final class SaveCloudBridge {
    private SaveCloudBridge() {}

    public static final class LocalInfo {
        public final File saveDir;
        public final String sha256;
        public final long sizeBytes;
        public final int fileCount;
        public final long modifiedEpochSec;
        public final boolean running;
        public final boolean busy;
        public final boolean exists;

        LocalInfo(File saveDir, String sha256, long sizeBytes, int fileCount, long modifiedEpochSec,
                  boolean running, boolean busy, boolean exists) {
            this.saveDir = saveDir;
            this.sha256 = sha256 == null ? "" : sha256;
            this.sizeBytes = Math.max(0, sizeBytes);
            this.fileCount = Math.max(0, fileCount);
            this.modifiedEpochSec = Math.max(0, modifiedEpochSec);
            this.running = running;
            this.busy = busy;
            this.exists = exists;
        }
    }

    public static final class GameInfo {
        public final String titleId;
        public final String name;
        public GameInfo(String titleId, String name) {
            this.titleId = titleId.toUpperCase(Locale.ROOT);
            this.name = name == null || name.isEmpty() ? this.titleId : name;
        }
    }

    public static List<GameInfo> libraryGames(Context c) {
        List<GameInfo> out = new ArrayList<>();
        try {
            for (Game g : Game.load(c)) {
                out.add(new GameInfo(g.titleId, g.name));
            }
        } catch (RuntimeException e) {
            // Return partial/empty list if library cannot be loaded.
        }
        return out;
    }

    public static Game findGame(Context c, String titleId) {
        if (titleId == null) return null;
        for (Game g : Game.load(c)) {
            if (g.titleId.equalsIgnoreCase(titleId)) return g;
        }
        return null;
    }

    public static String pickedOrDefaultUid(Context c, String titleId) {
        Game g = findGame(c, titleId);
        return g == null ? Users.defaultUid(c) : UserSaves.uid(c, g);
    }

    public static File resolveSaveDir(Context c, String uid, String titleId) {
        return userFolder(c, uid, Folders.save(c, findGame(c, titleId)));
    }

    private static File userFolder(Context c, String uid, File base) {
        if (base == null) return null;
        String u = uid == null || uid.isEmpty() ? Users.defaultUid(c) : uid;
        return Users.saveDir(base, u);
    }

    private static boolean inUse(File base, File save) {
        return SaveStore.inUse(base) || (!SaveStore.same(base, save) && SaveStore.inUse(save));
    }

    /** Computes deterministic SHA-256 over all files in {@code main/} and optional {@code device/} save parts. */
    public static LocalInfo inspect(Context c, String uid, String titleId) {
        if (titleId == null) return new LocalInfo(null, "", 0, 0, 0, false, false, false);
        String upper = titleId.toUpperCase(Locale.ROOT);
        File base = Folders.save(c, findGame(c, upper));
        File save = userFolder(c, uid, base);
        if (save == null) return new LocalInfo(null, "", 0, 0, 0, false, false, false);
        boolean running = inUse(base, save);
        boolean busy = SaveUi.busy(upper);
        if (running || busy) return new LocalInfo(save, "", 0, 0, 0, running, busy, save.isDirectory());
        Map<String, File> parts = SaveStore.parts(save);
        SaveCloudArchive.Info info = SaveCloudArchive.inspect(parts);
        return new LocalInfo(save, info.sha256, info.sizeBytes, info.fileCount,
                info.modifiedEpochSec, running, busy, info.exists);
    }

    /** The caller owns the staged file until the provider finishes reading it. */
    public static SaveCloudArchive exportZip(Context c, String uid, String titleId,
                                              long maxBytes, LocalInfo expected) throws IOException {
        if (titleId == null) throw new IOException("Invalid title ID.");
        String upper = titleId.toUpperCase(Locale.ROOT);
        if (SaveUi.busy(upper)) throw new IOException("A save operation is already running.");
        Game game = findGame(c, upper);
        File base = Folders.save(c, game);
        File save = userFolder(c, uid, base);
        if (save == null) throw new IOException("Save folder not found.");
        if (inUse(base, save)) throw new IOException("Stop the game before uploading its save.");

        File root = new File(c.getApplicationContext().getCacheDir(), "cloud");
        if (game == null || expected == null || expected.saveDir == null || !SaveStore.same(save, expected.saveDir))
            throw new IOException("Save folder changed. Refresh and try again.");
        return (SaveCloudArchive) UserSaves.locked(base, save,
                () -> SaveCloudArchive.stage(save, root, SaveUi.stamp(), maxBytes, expected.sha256));
    }

    /**
     * Unpacks a cloud ZIP safely (zip-slip refused) and restores it atomically through {@link SaveStore#restore},
     * which always backs up the current local save first ({@code -before-restore}).
     */
    public static String importZip(Context c, String uid, String titleId, File zipFile) throws IOException {
        if (titleId == null) throw new IOException("Invalid title ID.");
        if (zipFile == null || zipFile.length() == 0) throw new IOException("Cloud save archive is empty.");
        String upper = titleId.toUpperCase(Locale.ROOT);
        if (SaveUi.busy(upper)) throw new IOException("A save operation is already running.");
        Game g = findGame(c, upper);
        File base = Folders.save(c, g);
        File save = userFolder(c, uid, base);
        if (g == null || save == null) throw new IOException("Game is not in the library.");
        if (inUse(base, save)) throw new IOException("Stop the game before downloading a save.");

        File stageRoot = new File(new File(c.getApplicationContext().getFilesDir(), "cloud"), "import-" + upper + "-" + System.nanoTime());
        File unpackDir = new File(stageRoot, "unpacked");
        if (!unpackDir.mkdirs()) throw new IOException("Could not create import staging directory.");
        try {
            try (InputStream in = new FileInputStream(zipFile)) {
                SaveZip.unpack(in, unpackDir);
            }
            File root = SaveZip.importRoot(unpackDir);
            File backupsDir = SaveUi.target(c, g);
            SaveStore.Restored res = (SaveStore.Restored) UserSaves.locked(base, save,
                    () -> SaveStore.restore(root, save, backupsDir, SaveUi.stamp()));
            return res.before != null
                    ? "Downloaded save (" + res.now.files + " files). Previous save backed up locally."
                    : "Downloaded save (" + res.now.files + " files).";
        } finally {
            deleteTree(stageRoot);
        }
    }

    public static void keepPrevious(Context c, String uid, String title, String provider,
                                    File archive, String expectedHash) throws IOException {
        Game game = findGame(c, title);
        if (game == null) throw new IOException("Game is not in the library.");
        SaveCloudArchive.keepPrevious(archive, SaveUi.appBackups(c, game), SaveUi.stamp(), provider,
                uid, expectedHash, SaveBack.kept(c, game.titleId));
    }

    public static List<String> cloudConfiguredHint() { return Collections.emptyList(); }

    private static void deleteTree(File f) {
        if (f == null || !f.exists()) return;
        File[] children = f.listFiles();
        if (children != null) for (File ch : children) deleteTree(ch);
        f.delete();
    }
}
