package dev.peanuts.cloud;

import android.content.Context;

import java.io.File;
import java.io.IOException;
import java.io.InterruptedIOException;
import java.util.List;
import java.util.Map;

import dev.peanuts.app.SaveCloudBridge;

/** Shared by automatic, batch and single-game uploads. Keep network I/O outside the live save lock. */
final class CloudUpload {
    private CloudUpload() {}

    static CloudSaveBackend.Result<Void> publish(Context app, CloudSaveBackend backend, String uid,
                                                  CloudSaveEntry expected, File archive, CloudSaveEntry meta) throws IOException {
        String title = meta.titleId;
        if (expected != null) {
            try (CloudDownload previous = new CloudDownload(app.getCacheDir())) {
                CloudSaveBackend.Result<Void> read = backend.download(app, uid, title, previous.file);
                if (!read.ok) return read;
                if (expected.sizeBytes > 0 && previous.file.length() != expected.sizeBytes)
                    throw new IOException("The cloud save changed. Check again before uploading.");
                SaveCloudBridge.keepPrevious(app, uid, title, backend.id(), previous.file, expected.sha256);
            }
        }

        // The comparison sheet can stay open while another device publishes a save.
        CloudSaveBackend.Result<List<CloudSaveEntry>> result = backend.listForTitle(app, uid, title);
        Map<String, CloudSaveEntry> current = CloudSaveState.listed(result.ok, result.value);
        if (current == null) throw new IOException(CloudSaveText.LIST_FAILED);
        if (!CloudSaveState.sameRemote(expected, current.get(title)))
            throw new IOException("The cloud save changed. Check again before uploading.");
        if (Thread.currentThread().isInterrupted()) throw new InterruptedIOException();
        return backend.upload(app, uid, title, archive, meta);
    }
}
