package dev.peanuts.cloud;

import android.content.Context;
import android.content.Intent;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Binder;
import android.os.Build;
import android.os.Bundle;
import android.os.IBinder;
import android.os.RemoteException;
import android.os.ResultReceiver;
import android.util.Log;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

import dev.peanuts.app.SaveCloudBridge;
import dev.peanuts.ui.Toasts;

/**
 * Opt-in automatic upload after a started game's process exits. When {@link CloudSaveStore#autoUpload} is
 * {@code false} (the default), every entry point returns immediately with zero threads or network requests.
 * Never overwrites on conflict.
 */
public final class CloudSaveAutoSync {
    private CloudSaveAutoSync() {}

    private static final String TAG = "peanuts-cloud";
    private static final String ACK = "dev.peanuts.cloud.started";
    private static final AtomicReference<Launch> pending = new AtomicReference<>();

    private static final class Launch {
        final String uid, titleId;
        final File played;
        final IBinder process;
        final AtomicBoolean waiting = new AtomicBoolean();

        Launch(String uid, String titleId, File played, IBinder process) {
            this.uid = uid;
            this.titleId = titleId;
            this.played = played;
            this.process = process;
        }
    }

    /** The launcher owns the receiver. A cancelled picker or failed start sends nothing. */
    public static void watchStart(Context c, Intent game) {
        if (!CloudSaveStore.autoUpload(c)) return;
        // Program 1 shares the application's save. The ledger and provider use its library key.
        String card = game.getStringExtra("peanuts_list_id");
        String titleId = card == null ? game.getStringExtra("title_id") : card;
        if (!CloudSaveEntry.validTitleId(titleId)) return;
        Context app = c.getApplicationContext();
        game.putExtra(ACK, new ResultReceiver(null) {
            @Override protected void onReceiveResult(int code, Bundle data) {
                if (data == null) return;
                String uid = data.getString("uid"), path = data.getString("played");
                IBinder process = data.getBinder("process");
                if (uid == null || uid.isEmpty() || path == null || process == null || !CloudSaveStore.autoUpload(app)) return;
                Launch run = new Launch(uid, titleId, new File(path), process);
                pending.set(run);
                // Home may already have resumed, or stayed visible on another display.
                watchExit(app, run);
            }
        });
    }

    /** Called in :game after Native.start succeeded, with the same user and directory as the host. */
    @SuppressWarnings("deprecation") // Android 12 has only the untyped overload
    public static void started(Intent game, String uid, File played) {
        ResultReceiver receiver = game.getParcelableExtra(ACK);
        if (receiver == null) return;
        Bundle data = new Bundle();
        data.putString("uid", uid);
        data.putString("played", played.getAbsolutePath());
        data.putBinder("process", new Binder());
        receiver.send(0, data);
    }

    public static void onLauncherResumed(Context c) {
        if (!CloudSaveStore.autoUpload(c)) {
            pending.set(null);
            return;
        }
        Launch run = pending.get();
        if (run != null) watchExit(c.getApplicationContext(), run);
    }

    private static void watchExit(Context app, Launch run) {
        if (!run.waiting.compareAndSet(false, true)) return;
        IBinder.DeathRecipient stopped = () -> new Thread(() -> runOnce(app, run), "pn-cloud-autosync").start();
        // Home can resume before :game exits and releases its save lock.
        try { run.process.linkToDeath(stopped, 0); }
        catch (RemoteException gone) { stopped.binderDied(); }
    }

    private static void runOnce(Context app, Launch run) {
        String uid = run.uid, titleId = run.titleId;
        try {
            if (pending.get() != run || !CloudSaveStore.autoUpload(app)) return;
            SaveCloudBridge.LocalInfo local = SaveCloudBridge.inspect(app, uid, titleId);
            if (local.running || local.busy) {
                run.waiting.set(false); // a later resume can check after the other operation finishes
                return;
            }
            if (!pending.compareAndSet(run, null) || !local.exists || local.sha256.isEmpty()
                    || !run.played.equals(local.saveDir.getAbsoluteFile()) || !CloudSaveStore.autoUpload(app)) return;

            CloudSaveBackend backend = CloudSaveBackends.selected(app, uid);
            if (backend == null || !backend.has(CloudSaveCapability.UPLOAD) || !backend.has(CloudSaveCapability.AUTO_SYNC)) return;
            if (CloudSaveStore.wifiOnly(app) && !onWifi(app) && backend.kind() != CloudSaveBackend.Kind.FOLDER) {
                CloudSaveStore.lastAutoNote(app, "Skipped upload (waiting for Wi-Fi)");
                return;
            }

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
            pending.compareAndSet(run, null);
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
