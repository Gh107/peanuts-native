package dev.peanuts.cloud;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.InterruptedIOException;
import java.io.OutputStream;
import java.nio.file.Files;

/** One private archive per download. The owner keeps it only through the validated restore. */
final class CloudDownload implements AutoCloseable {
    final File file;

    CloudDownload(File cache) throws IOException {
        file = File.createTempFile("cloud-save-", ".zip", cache);
    }

    @Override public void close() throws IOException {
        Files.deleteIfExists(file.toPath());
    }

    static void copy(InputStream in, File target, long expected, long cap) throws IOException {
        if (expected > cap) throw new IOException("Save archive exceeds the download limit.");
        try (OutputStream out = Files.newOutputStream(target.toPath())) {
            byte[] buf = new byte[16_384];
            long total = 0;
            for (int n; (n = in.read(buf)) != -1; ) {
                if (Thread.currentThread().isInterrupted()) throw new InterruptedIOException();
                total += n;
                if (total > cap) throw new IOException("Save archive exceeds the download limit.");
                out.write(buf, 0, n);
            }
            if (total == 0 || (expected >= 0 && total != expected)) throw new IOException("Incomplete save archive.");
        }
    }
}
