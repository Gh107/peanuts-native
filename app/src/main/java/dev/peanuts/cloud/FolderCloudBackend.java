package dev.peanuts.cloud;

import android.content.Context;

import java.io.File;
import java.io.IOException;
import java.util.Collections;
import java.util.EnumSet;
import java.util.List;
import java.util.Set;

/** Non-online synced-folder cloud save backend (Syncthing, FolderSync, DriveSync, SD card, NAS). */
public final class FolderCloudBackend implements CloudSaveBackend {
    public static final String ID = "folder";
    public static final FolderCloudBackend INSTANCE = new FolderCloudBackend();

    private static final Set<CloudSaveCapability> CAPS = Collections.unmodifiableSet(EnumSet.allOf(CloudSaveCapability.class));

    private FolderCloudBackend() {}

    @Override public String id() { return ID; }
    @Override public String displayName() { return "Synced folder"; }
    @Override public Kind kind() { return Kind.FOLDER; }
    @Override public String attributionLine() { return null; }
    @Override public boolean enabled() { return true; }
    @Override public Set<CloudSaveCapability> capabilities() { return CAPS; }
    @Override public long maxSaveBytes() { return FolderCloudClient.MAX_SAVE_BYTES; }

    @Override public boolean configured(Context c, String uid) {
        String p = CloudSaveStore.folderPath(c);
        return p != null && !p.isEmpty();
    }

    @Override public String subtitle(Context c, String uid) {
        String p = CloudSaveStore.folderPath(c);
        return p == null || p.isEmpty() ? "Not configured" : p;
    }

    private FolderCloudClient client(Context c) {
        return new FolderCloudClient(new File(CloudSaveStore.folderPath(c)));
    }

    @Override public Result<List<CloudSaveEntry>> list(Context c, String uid) {
        return listForTitle(c, uid, null);
    }

    @Override public Result<List<CloudSaveEntry>> listForTitle(Context c, String uid, String titleId) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "Synced folder is not set.");
        try { return Result.ok(client(c).list(uid, titleId)); }
        catch (IOException | RuntimeException e) { return Result.fail("io", 0, "Could not read the synced folder."); }
    }

    @Override public Result<Void> download(Context c, String uid, String titleId, java.io.File target) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "Synced folder is not set.");
        try { client(c).download(uid, titleId, maxSaveBytes(), target); return Result.ok(null); }
        catch (IOException | RuntimeException e) { return Result.fail("io", 0, "Could not read the cloud save file."); }
    }

    @Override public Result<Void> upload(Context c, String uid, String titleId, java.io.File archive, CloudSaveEntry meta) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "Synced folder is not set.");
        try { client(c).upload(uid, titleId, archive, meta); return Result.ok(null); }
        catch (IOException | RuntimeException e) { return Result.fail("io", 0, "Could not write to the synced folder."); }
    }

    @Override public Result<Void> delete(Context c, String uid, String titleId) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "Synced folder is not set.");
        try { client(c).delete(uid, titleId); return Result.ok(null); }
        catch (IOException | RuntimeException e) { return Result.fail("io", 0, "Could not delete the cloud save file."); }
    }

    @Override public Result<Void> testConnection(Context c, String uid) {
        if (!configured(c, uid)) return Result.fail("not_configured", 0, "Synced folder is not set.");
        if (client(c).usable()) return Result.ok(null);
        return Result.fail("io", 0, "Folder is missing or not writable.");
    }
}
