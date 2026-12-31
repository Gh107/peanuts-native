package dev.peanuts.cloud;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.util.Log;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.util.List;
import java.util.Map;

import dev.peanuts.app.SaveCloudBridge;
import dev.peanuts.ui.Toasts;

/**
 * Opt-in automatic upload after a game exits cleanly. Zero idle cost: when {@link CloudSaveStore#autoUpload} is
 * {@code false} (the default), every entry point returns immediately with zero threads or network requests.
 * Never overwrites on conflict.
 */
public final class CloudSaveAutoSync {
    private CloudSaveAutoSync() {}

    private static final String TAG = "peanuts-cloud";
    private static volatile String pendingUid;
    private static volatile String pendingTitleId;

    /** Called by the launcher when a game starts; tracks nothing when auto-upload is off. */
    public static void noteLaunched(Context c, String uid, String titleId) {
        if (!CloudSaveStore.autoUpload(c)) return;
        pendingUid = uid;
        pendingTitleId = titleId;
    }

    /** Called when the launcher returns to the front; uploads only after the game releases its save lock. */
    public static void onLauncherResumed(Context c) {
        if (!CloudSaveStore.autoUpload(c)) return;
        String uid = pendingUid;
        String tid = pendingTitleId;
        if (uid == null || tid == null) return;
        SaveCloudBridge.LocalInfo info = SaveCloudBridge.inspect(c, uid, tid);
        if (info.running || info.busy) return;
        pendingUid = null;
        pendingTitleId = null;
        onGameStopped(c, uid, tid);
    }

    public static void onGameStopped(Context c, String uid, String titleId) {
        Context app = c.getApplicationContext();
        if (!CloudSaveStore.autoUpload(app)) return;
        CloudSaveBackend backend = CloudSaveBackends.selected(app, uid);
        if (backend == null || !backend.has(CloudSaveCapability.UPLOAD) || !backend.has(CloudSaveCapability.AUTO_SYNC)) return;
        if (CloudSaveStore.wifiOnly(app) && !onWifi(app) && backend.kind() != CloudSaveBackend.Kind.FOLDER) {
            CloudSaveStore.lastAutoNote(app, "Skipped upload (waiting for Wi-Fi)");
            return;
        }
        new Thread(() -> runOnce(app, backend, uid, titleId), "pn-cloud-autosync").start();
    }

    private static void runOnce(Context app, CloudSaveBackend backend, String uid, String titleId) {
        try {
            SaveCloudBridge.LocalInfo local = SaveCloudBridge.inspect(app, uid, titleId);
            if (!local.exists || local.running || local.busy || local.sha256.isEmpty()) return;

            CloudSaveBackend.Result<List<CloudSaveEntry>> lr = backend.listForTitle(app, uid, titleId);
            Map<String, CloudSaveEntry> remotes = CloudSaveState.listed(lr.ok, lr.value);
            if (remotes == null) {
                Log.w(TAG, "auto-sync list skipped (" + backend.id() + "): " + lr.errorCode);
                return;
            }
            CloudSaveEntry remote = remotes.get(titleId.toUpperCase(java.util.Locale.ROOT));
            File ledgerFile = CloudSaveStore.ledgerFile(app, backend.id(), uid);
            Map<String, CloudSaveState.LedgerEntry> ledger = CloudSaveLedger.load(ledgerFile);
            CloudSaveState.LocalSnapshot snap = new CloudSaveState.LocalSnapshot(
                    local.sha256, local.sizeBytes, local.fileCount, local.modifiedEpochSec);
            CloudSaveState.Status st = CloudSaveState.compare(snap, remote, ledger.get(titleId.toUpperCase(java.util.Locale.ROOT)));

            if (st == CloudSaveState.Status.CONFLICT) {
                CloudSaveStore.lastAutoNote(app, "Conflict detected for " + titleId + ", skipped auto-upload");
                Log.i(TAG, "auto-sync skipped on conflict for " + titleId);
                return;
            }
            if (st != CloudSaveState.Status.LOCAL_ONLY && st != CloudSaveState.Status.LOCAL_NEWER) return;

            try (dev.peanuts.app.SaveCloudArchive zip = SaveCloudBridge.exportZip(app, uid, titleId, backend.maxSaveBytes(), local)) {
                CloudSaveEntry meta = new CloudSaveEntry(titleId, zip.file.length(), local.modifiedEpochSec, local.sha256,
                        Build.MODEL, local.fileCount, "");
                CloudSaveBackend.Result<Void> up = CloudUpload.publish(app, backend, uid, remote, zip.file, meta);
                if (!up.ok) {
                    Log.w(TAG, "auto-sync upload failed (" + backend.id() + "): " + up.errorCode);
                    return;
                }
                if (up.unverifiedUpload) {
                    CloudSaveStore.lastAutoNote(app, up.message);
                    app.getMainExecutor().execute(() -> Toasts.makeText(app, up.message, Toast.LENGTH_LONG).show());
                    return;
                }
                CloudSaveLedger.recordSync(ledgerFile, titleId, new CloudSaveState.LedgerEntry(
                        local.sha256, local.modifiedEpochSec, zip.file.length(), local.sha256, System.currentTimeMillis(), Build.MODEL));
            }
            CloudSaveStore.lastAutoNote(app, "Uploaded " + titleId + " to " + backend.displayName());
            Log.i(TAG, "auto-sync uploaded " + titleId + " to " + backend.id());
        } catch (dev.peanuts.app.SaveCloudArchive.UnreadableBackup e) {
            CloudSaveStore.lastAutoNote(app, titleId + " - " + e.getMessage());
        } catch (IOException | RuntimeException e) {
            Log.w(TAG, "auto-sync skipped: " + e.getClass().getSimpleName());
        }
    }

    private static boolean onWifi(Context c) {
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        if (cm == null) return true;
        try {
            Network net = cm.getActiveNetwork();
            if (net == null) return false;
            NetworkCapabilities caps = cm.getNetworkCapabilities(net);
            return caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI);
        } catch (SecurityException e) {
            return true;
        }
    }
}
