package dev.peanuts.cloud;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Pure-Java synced-folder cloud save client (for Syncthing, FolderSync, DriveSync, SD cards, or NAS mounts).
 * Enforces canonical path containment inside the configured root folder and atomic temp-file replacement.
 */
public final class FolderCloudClient {
    public static final long MAX_SAVE_BYTES = 512L << 20;
    private static final int MAX_META_BYTES = 16_384;

    private final File root;

    public FolderCloudClient(File root) {
        this.root = root;
    }

    private static boolean validUid(String uid) {
        return uid != null && uid.matches("[A-Za-z0-9_-]{1,64}");
    }

    private File userDir(String uid) throws IOException {
        if (!validUid(uid)) throw new IOException("invalid user id");
        File canonRoot = root.getCanonicalFile();
        File target = new File(canonRoot, uid).getCanonicalFile();
        String prefix = canonRoot.getPath() + File.separator;
        if (!target.getPath().startsWith(prefix)) throw new IOException("path traversal rejected");
        return target;
    }

    private File fileIn(File userDir, String name) throws IOException {
        File target = new File(userDir, name).getCanonicalFile();
        String prefix = userDir.getPath() + File.separator;
        if (!target.getPath().startsWith(prefix)) throw new IOException("path traversal rejected");
        return target;
    }

    public boolean usable() {
        return root != null && root.isDirectory() && root.canWrite();
    }

    public List<CloudSaveEntry> list(String uid) throws IOException {
        File dir = userDir(uid);
        if (!root.isDirectory()) throw new IOException("Synced folder unavailable");
        if (Files.notExists(dir.toPath())) return Collections.emptyList();
        File[] files = dir.listFiles();
        if (files == null) throw new IOException("Could not list the synced folder");
        List<CloudSaveEntry> out = new ArrayList<>();
        for (File f : files) {
            if (!f.isFile()) continue;
            String name = f.getName();
            if (!name.toLowerCase(Locale.ROOT).endsWith(".zip") || name.length() != 20) continue;
            String tid = name.substring(0, 16);
            if (!CloudSaveEntry.validTitleId(tid)) continue;
            String upper = tid.toUpperCase(Locale.ROOT);
            long size = f.length();
            long mod = Math.max(0, f.lastModified() / 1000L);
            Map<String, Object> meta = readMeta(fileIn(dir, upper + ".meta.json"));
            out.add(CloudSaveEntry.fromMetaJson(upper, size, mod, meta));
        }
        return out;
    }

    private Map<String, Object> readMeta(File f) {
        if (!f.isFile() || f.length() > MAX_META_BYTES) return null;
        try {
            return CloudJson.object(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8));
        } catch (IOException e) {
            return null;
        }
    }

    public byte[] download(String uid, String titleId, long maxBytes) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IOException("invalid title id");
        File f = fileIn(userDir(uid), titleId.toUpperCase(Locale.ROOT) + ".zip");
        if (!f.isFile()) throw new IOException("cloud save not found");
        long cap = maxBytes > 0 ? maxBytes : MAX_SAVE_BYTES;
        if (f.length() > cap) throw new IOException("cloud save exceeds limit");
        return Files.readAllBytes(f.toPath());
    }

    public void upload(String uid, String titleId, java.io.File archive, CloudSaveEntry meta) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IOException("invalid title id");
        if (archive == null || archive.length() == 0) throw new IOException("empty save archive");
        if (archive.length() > MAX_SAVE_BYTES) throw new IOException("save archive exceeds limit");
        File dir = userDir(uid);
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("cannot create user sync folder");
        String upper = titleId.toUpperCase(Locale.ROOT);
        writeAtomic(fileIn(dir, upper + ".zip"), archive, null);
        if (meta != null) {
            byte[] metaBytes = CloudJson.write(meta.toMetaJson()).getBytes(StandardCharsets.UTF_8);
            writeAtomic(fileIn(dir, upper + ".meta.json"), null, metaBytes);
        }
    }

    public void delete(String uid, String titleId) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IOException("invalid title id");
        File dir = userDir(uid);
        String upper = titleId.toUpperCase(Locale.ROOT);
        File zip = fileIn(dir, upper + ".zip");
        File meta = fileIn(dir, upper + ".meta.json");
        if (zip.exists() && !zip.delete()) throw new IOException("cannot delete save archive");
        if (meta.exists() && !meta.delete()) throw new IOException("cannot delete save metadata");
    }

    private static void writeAtomic(File target, File archive, byte[] bytes) throws IOException {
        File tmp = File.createTempFile("save-", ".tmp", target.getParentFile());
        try {
            try (FileOutputStream out = new FileOutputStream(tmp)) {
                if (archive != null) Files.copy(archive.toPath(), out);
                else out.write(bytes);
                out.getFD().sync();
            }
            try {
                Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
            } catch (AtomicMoveNotSupportedException e) {
                Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING);
            }
        } finally {
            tmp.delete();
        }
    }
}
