package dev.peanuts.app;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.FilterOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.Map;
import java.util.TreeMap;

/** A verified backup, scoped to one upload. */
public final class SaveCloudArchive implements AutoCloseable {
    public final File file;
    private final File stage;

    private SaveCloudArchive(File stage) {
        this.stage = stage;
        file = new File(stage, "upload.zip");
    }

    @Override public void close() { SaveStore.deleteTree(stage); }

    static final class Info {
        final String sha256;
        final long sizeBytes, modifiedEpochSec;
        final int fileCount;
        final boolean exists;

        Info(String sha, long bytes, int count, long modified, boolean present) {
            sha256 = sha;
            sizeBytes = bytes;
            fileCount = count;
            modifiedEpochSec = modified;
            exists = present;
        }
    }

    static Info inspect(Map<String, File> parts) {
        TreeMap<String, File> all = new TreeMap<>();
        for (Map.Entry<String, File> part : parts.entrySet()) {
            File dir = part.getValue();
            if (!dir.isDirectory()) continue;
            try {
                for (Map.Entry<String, File> fe : PackZip.files(dir).entrySet()) {
                    all.put(part.getKey() + "/" + fe.getKey(), fe.getValue());
                }
            } catch (IOException e) {
                return new Info("", 0, 0, 0, true);
            }
        }
        if (all.isEmpty()) {
            return new Info("", 0, 0, 0, false);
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
            return new Info("", totalBytes, all.size(), newestMs / 1000L, true);
        }
        return new Info(hex(md.digest()), totalBytes, all.size(), newestMs / 1000L, true);
    }

    static final class Limited extends FilterOutputStream {
        private long remaining;
        Limited(OutputStream out, long max) {
            super(out);
            remaining = max > 0 ? max : Long.MAX_VALUE;
        }
        private void reserve(int count) throws IOException {
            if (count > remaining) throw new IOException("Save archive exceeds this provider's size limit.");
            remaining -= count;
        }
        @Override public void write(int value) throws IOException {
            reserve(1);
            out.write(value);
        }
        @Override public void write(byte[] data, int off, int len) throws IOException {
            reserve(len);
            out.write(data, off, len);
        }
    }

    static SaveCloudArchive stage(File save, File root, String name, long max, String expected) throws IOException {
        Files.createDirectories(root.toPath());
        SaveCloudArchive zip = new SaveCloudArchive(Files.createTempDirectory(root.toPath(), "export-").toFile());
        boolean ready = false;
        try {
            // backup takes the save lock and verifies both parts. Never acquire it recursively.
            File dir = SaveStore.backup(save, zip.stage, name).dir;
            Map<String, File> parts = new TreeMap<>();
            for (String key : new String[]{SaveStore.MAIN, SaveStore.DEVICE}) parts.put(key, new File(dir, key));
            Info actual = inspect(parts);
            // The approved digest includes every path, length and byte. Keep the source
            // modification time from that inspection, since backup files have new mtimes.
            if (actual.sha256.isEmpty() || !actual.sha256.equals(expected))
                throw new IOException("Save changed before upload. Refresh and try again.");
            try (OutputStream out = new Limited(new java.io.BufferedOutputStream(new FileOutputStream(zip.file)), max)) {
                SaveZip.write(dir, out);
            }
            try (InputStream in = new FileInputStream(zip.file)) {
                String diff = SaveZip.check(in, dir);
                if (diff != null) throw new IOException("Backup verification failed: " + diff);
            }
            ready = true;
            return zip;
        } finally {
            if (!ready) zip.close();
        }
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
