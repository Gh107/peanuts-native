package dev.peanuts.app;

import android.content.Context;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;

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
        Game g = findGame(c, titleId);
        if (g == null) return null;
        File base = Folders.save(c, g);
        if (base == null) return null;
        String u = uid == null || uid.isEmpty() ? Users.defaultUid(c) : uid;
        return Users.saveDir(base, u);
    }

    /** Computes deterministic SHA-256 over all files in {@code main/} and optional {@code device/} save parts. */
    public static LocalInfo inspect(Context c, String uid, String titleId) {
        if (titleId == null) return new LocalInfo(null, "", 0, 0, 0, false, false, false);
        String upper = titleId.toUpperCase(Locale.ROOT);
        File save = resolveSaveDir(c, uid, upper);
        if (save == null) return new LocalInfo(null, "", 0, 0, 0, false, false, false);
        boolean running = SaveStore.inUse(save);
        boolean busy = SaveUi.busy(upper);
        Map<String, File> parts = SaveStore.parts(save);
        TreeMap<String, File> all = new TreeMap<>();
        for (Map.Entry<String, File> part : parts.entrySet()) {
            File dir = part.getValue();
            if (!dir.isDirectory()) continue;
            try {
                for (Map.Entry<String, File> fe : PackZip.files(dir).entrySet()) {
                    all.put(part.getKey() + "/" + fe.getKey(), fe.getValue());
                }
            } catch (IOException e) {
                return new LocalInfo(save, "", 0, 0, 0, running, busy, true);
            }
        }
        if (all.isEmpty()) {
            return new LocalInfo(save, "", 0, 0, 0, running, busy, false);
        }
        long totalBytes = 0;
        long newestMs = 0;
        MessageDigest md = Nup.sha256();
        byte[] buf = new byte[16_384];
        try {
            for (Map.Entry<String, File> e : all.entrySet()) {
                File f = e.getValue();
                md.update(e.getKey().getBytes(StandardCharsets.UTF_8));
                md.update((byte) 0);
                long sz = f.length();
                totalBytes += sz;
                long m = f.lastModified();
                if (m > newestMs) newestMs = m;
                md.update(Long.toString(sz).getBytes(StandardCharsets.US_ASCII));
                md.update((byte) 0);
                try (InputStream in = new FileInputStream(f)) {
                    for (int n; (n = in.read(buf)) > 0; ) md.update(buf, 0, n);
                }
            }
        } catch (IOException e) {
            return new LocalInfo(save, "", totalBytes, all.size(), newestMs / 1000L, running, busy, true);
        }
        return new LocalInfo(save, hex(md.digest()), totalBytes, all.size(), newestMs / 1000L, running, busy, true);
    }

    /** Creates a verified SaveZip backup archive under lock and returns its raw ZIP bytes. */
    public static byte[] exportZip(Context c, String uid, String titleId, long maxBytes) throws IOException {
        if (titleId == null) throw new IOException("Invalid title ID.");
        String upper = titleId.toUpperCase(Locale.ROOT);
        if (SaveUi.busy(upper)) throw new IOException("A save operation is already running.");
        File save = resolveSaveDir(c, uid, upper);
        if (save == null) throw new IOException("Save folder not found.");
        if (SaveStore.inUse(save)) throw new IOException("Stop the game before uploading its save.");

        File stageRoot = new File(new File(c.getApplicationContext().getFilesDir(), "cloud"), "staging-" + upper + "-" + System.nanoTime());
        if (!stageRoot.mkdirs()) throw new IOException("Could not create staging directory.");
        try (SaveStore.Lock lock = SaveStore.lock(save)) {
            if (lock == null) throw new IOException("Stop the game before uploading its save.");
            String name = SaveUi.stamp();
            SaveStore.Backup b = SaveStore.backup(save, stageRoot, name);
            File backupDir = new File(stageRoot, b.name);
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            SaveZip.write(backupDir, out);
            byte[] zip = out.toByteArray();
            if (maxBytes > 0 && zip.length > maxBytes) {
                throw new IOException("Save archive exceeds this provider's size limit.");
            }
            String diff = SaveZip.check(new ByteArrayInputStream(zip), backupDir);
            if (diff != null) throw new IOException("Backup verification failed: " + diff);
            return zip;
        } finally {
            deleteTree(stageRoot);
        }
    }

    /**
     * Unpacks a cloud ZIP safely (zip-slip refused) and restores it atomically through {@link SaveStore#restore},
     * which always backs up the current local save first ({@code -before-restore}).
     */
    public static String importZip(Context c, String uid, String titleId, byte[] zipBytes) throws IOException {
        if (titleId == null) throw new IOException("Invalid title ID.");
        if (zipBytes == null || zipBytes.length == 0) throw new IOException("Cloud save archive is empty.");
        String upper = titleId.toUpperCase(Locale.ROOT);
        if (SaveUi.busy(upper)) throw new IOException("A save operation is already running.");
        Game g = findGame(c, upper);
        File save = resolveSaveDir(c, uid, upper);
        if (g == null || save == null) throw new IOException("Game is not in the library.");
        if (SaveStore.inUse(save)) throw new IOException("Stop the game before downloading a save.");

        File stageRoot = new File(new File(c.getApplicationContext().getFilesDir(), "cloud"), "import-" + upper + "-" + System.nanoTime());
        File zipFile = new File(stageRoot, "cloud.zip");
        File unpackDir = new File(stageRoot, "unpacked");
        if (!unpackDir.mkdirs()) throw new IOException("Could not create import staging directory.");
        try {
            try (FileOutputStream fos = new FileOutputStream(zipFile)) {
                fos.write(zipBytes);
                fos.getFD().sync();
            }
            try (InputStream in = new FileInputStream(zipFile)) {
                SaveZip.unpack(in, unpackDir);
            }
            File root = SaveZip.importRoot(unpackDir);
            File backupsDir = SaveUi.target(c, g);
            SaveStore.Restored res = SaveStore.restore(root, save, backupsDir, SaveUi.stamp());
            return res.before != null
                    ? "Downloaded save (" + res.now.files + " files). Previous save backed up locally."
                    : "Downloaded save (" + res.now.files + " files).";
        } finally {
            deleteTree(stageRoot);
        }
    }

    public static List<String> cloudConfiguredHint() { return Collections.emptyList(); }

    private static void deleteTree(File f) {
        if (f == null || !f.exists()) return;
        File[] children = f.listFiles();
        if (children != null) for (File ch : children) deleteTree(ch);
        f.delete();
    }

    private static String hex(byte[] b) {
        char[] h = "0123456789abcdef".toCharArray();
        char[] out = new char[b.length * 2];
        for (int i = 0; i < b.length; i++) {
            int v = b[i] & 0xff;
            out[i * 2] = h[v >>> 4];
            out[i * 2 + 1] = h[v & 0x0f];
        }
        return new String(out);
    }
}
