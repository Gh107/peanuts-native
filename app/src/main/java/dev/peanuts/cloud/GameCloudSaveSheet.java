package dev.peanuts.cloud;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.widget.LinearLayout;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;

import dev.peanuts.app.SaveCloudBridge;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.Toasts;

/** Per-game Cloud saves {@link Sheet} showing 3-way local vs cloud comparison and safe upload/download/delete actions. */
public final class GameCloudSaveSheet {
    private GameCloudSaveSheet() {}

    private static final Handler UI = new Handler(Looper.getMainLooper());

    public static String rowLine(Context c, String titleId, String uid) {
        CloudSaveBackend b = CloudSaveBackends.selected(c, uid);
        if (b == null) return CloudSaveText.NO_BACKEND_LINE;
        File lf = CloudSaveStore.ledgerFile(c, b.id(), uid);
        CloudSaveState.LedgerEntry le = CloudSaveLedger.load(lf).get(titleId.toUpperCase(Locale.ROOT));
        if (le != null && le.lastSyncedAtMs > 0) {
            return b.displayName() + ", last synced " + CloudSaveText.formatDate(le.lastSyncedAtMs / 1000L);
        }
        return b.displayName();
    }

    public static void open(Activity a, String titleId, String gameName, String uid, Runnable changed) {
        List<CloudSaveBackend> cfg = CloudSaveBackends.configured(a, uid);
        if (cfg.isEmpty()) {
            Sheet.Body body = new Sheet.Body(a);
            body.text("No cloud save service is configured yet. Set up Rustendo, WebDAV / Nextcloud, or a synced folder.");
            AlertDialog d = PUi.sheet(a, CloudSaveText.TITLE, body)
                    .setPositiveButton(CloudSaveText.CONFIGURE, Feel.confirm((dd, w) -> CloudSavesHubPage.open(a, null, uid)))
                    .setNegativeButton(CloudSaveText.CANCEL, null).create();
            Feel.dialog(d);
            d.show();
            return;
        }
        CloudSaveBackend initial = CloudSaveBackends.selected(a, uid);
        if (initial == null) initial = cfg.get(0);
        inspectAndShow(a, initial, cfg, titleId.toUpperCase(Locale.ROOT), gameName, uid, changed);
    }

    /** Opens the per-game Cloud saves sheet scoped strictly to one backend without changing the global default service. */
    public static void openForBackend(Activity a, CloudSaveBackend backend, String titleId, String gameName, String uid, Runnable changed) {
        if (backend == null) { open(a, titleId, gameName, uid, changed); return; }
        inspectAndShow(a, backend, java.util.Collections.singletonList(backend), titleId.toUpperCase(Locale.ROOT), gameName, uid, changed);
    }

    private static void inspectAndShow(Activity a, CloudSaveBackend backend, List<CloudSaveBackend> choices,
                                       String titleId, String gameName, String uid, Runnable changed) {
        AlertDialog wait = new Sheet(a).setMessage(CloudSaveText.CHECKING).setCancelable(false).show();
        Context app = a.getApplicationContext();
        new Thread(() -> {
            SaveCloudBridge.LocalInfo local = SaveCloudBridge.inspect(app, uid, titleId);
            if (local.running || local.busy) {
                UI.post(() -> {
                    try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                    Toasts.makeText(app, local.running ? CloudSaveText.GAME_RUNNING : CloudSaveText.SAVE_BUSY, Toast.LENGTH_LONG).show();
                });
                return;
            }
            CloudSaveBackend.Result<List<CloudSaveEntry>> lr = backend.listForTitle(app, uid, titleId);
            java.util.Map<String, CloudSaveEntry> remotes = CloudSaveState.listed(lr.ok, lr.value);
            if (remotes == null) {
                UI.post(() -> {
                    try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                    Toasts.makeText(app, lr.message.isEmpty() ? CloudSaveText.LIST_FAILED : lr.message, Toast.LENGTH_LONG).show();
                });
                return;
            }
            CloudSaveEntry remote = remotes.get(titleId);
            File ledgerFile = CloudSaveStore.ledgerFile(app, backend.id(), uid);
            CloudSaveState.LedgerEntry le = CloudSaveLedger.load(ledgerFile).get(titleId);
            CloudSaveState.LocalSnapshot snap = local.exists
                    ? new CloudSaveState.LocalSnapshot(local.sha256, local.sizeBytes, local.fileCount, local.modifiedEpochSec)
                    : null;
            CloudSaveState.Status status = CloudSaveState.compare(snap, remote, le);
            UI.post(() -> {
                try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                if (a.isFinishing() || a.isDestroyed()) return;
                showComparison(a, backend, choices, titleId, gameName, uid, local, remote, status, changed);
            });
        }, "pn-cloud-check").start();
    }

    private static void showComparison(Activity a, CloudSaveBackend backend, List<CloudSaveBackend> choices,
                                       String titleId, String gameName, String uid,
                                       SaveCloudBridge.LocalInfo local, CloudSaveEntry remote,
                                       CloudSaveState.Status status, Runnable changed) {
        Sheet.Body body = new Sheet.Body(a);
        body.text(gameName + " (" + backend.displayName() + ")");
        body.note("Status: " + CloudSaveText.statusLabel(status));
        if (status == CloudSaveState.Status.CONFLICT && backend.kind() == CloudSaveBackend.Kind.WEBDAV
                && remote != null && remote.unverifiedArchive) {
            body.note(CloudSaveText.WEBDAV_CONFLICT_NOTE);
        }
        if (local.running) body.note(CloudSaveText.GAME_RUNNING);

        body.text(CloudSaveText.LOCAL_LABEL + ": " + (local.exists
                ? CloudSaveText.summaryLine(local.modifiedEpochSec, local.sizeBytes, local.fileCount, "")
                : CloudSaveText.NO_LOCAL));
        body.text(CloudSaveText.CLOUD_LABEL + ": " + (remote != null
                ? CloudSaveText.summaryLine(remote.modifiedEpochSec, remote.sizeBytes, remote.fileCount, remote.deviceName)
                : CloudSaveText.NO_CLOUD));
        if (remote != null && backend.has(CloudSaveCapability.DOWNLOAD)) {
            body.note(CloudSaveText.DOWNLOAD_NOTE);
        }

        LinearLayout actions = new LinearLayout(a);
        actions.setOrientation(LinearLayout.VERTICAL);
        AlertDialog[] holder = new AlertDialog[1];

        if (choices.size() > 1) {
            PUi.add(actions, PUi.button(a, CloudSaveText.DEFAULT_SERVICE + ": " + backend.displayName(), PUi.Kind.TONAL, Feel.button(v -> {
                if (holder[0] != null) holder[0].dismiss();
                pickBackend(a, choices, titleId, gameName, uid, changed);
            })), 4, PUi.fill());
        }
        if (status == CloudSaveState.Status.CONFLICT) {
            if (backend.has(CloudSaveCapability.UPLOAD) && local.exists && !local.running) {
                PUi.add(actions, PUi.button(a, CloudSaveText.KEEP_LOCAL, PUi.Kind.PRIMARY, Feel.button(v -> {
                    if (holder[0] != null) holder[0].dismiss();
                    doUpload(a, backend, titleId, gameName, uid, local, changed);
                })), 6, PUi.fill());
            }
            if (backend.has(CloudSaveCapability.DOWNLOAD) && remote != null && !local.running) {
                PUi.add(actions, PUi.button(a, CloudSaveText.USE_CLOUD, PUi.Kind.TONAL, Feel.button(v -> {
                    if (holder[0] != null) holder[0].dismiss();
                    doDownload(a, backend, titleId, gameName, uid, remote, changed);
                })), 6, PUi.fill());
            }
        } else {
            if (backend.has(CloudSaveCapability.UPLOAD) && local.exists && !local.running) {
                PUi.add(actions, PUi.button(a, CloudSaveText.UPLOAD_SAVE, PUi.Kind.PRIMARY, Feel.button(v -> {
                    if (holder[0] != null) holder[0].dismiss();
                    doUpload(a, backend, titleId, gameName, uid, local, changed);
                })), 6, PUi.fill());
            }
            if (backend.has(CloudSaveCapability.DOWNLOAD) && remote != null && !local.running) {
                PUi.add(actions, PUi.button(a, CloudSaveText.DOWNLOAD_SAVE, PUi.Kind.TONAL, Feel.button(v -> {
                    if (holder[0] != null) holder[0].dismiss();
                    doDownload(a, backend, titleId, gameName, uid, remote, changed);
                })), 6, PUi.fill());
            }
        }
        if (backend.has(CloudSaveCapability.DELETE) && remote != null) {
            PUi.add(actions, PUi.button(a, CloudSaveText.DELETE_CLOUD, PUi.Kind.DANGER, Feel.button(v -> {
                if (holder[0] != null) holder[0].dismiss();
                PUi.confirmDanger(a, CloudSaveText.DELETE_CLOUD_TITLE, CloudSaveText.DELETE_CLOUD_BODY, CloudSaveText.DELETE_CLOUD,
                        () -> doDelete(a, backend, titleId, uid, changed));
            })), 6, PUi.fill());
        }
        PUi.add(body, actions, 8, PUi.fill());

        AlertDialog d = PUi.sheet(a, CloudSaveText.TITLE, body)
                .setNegativeButton(CloudSaveText.CLOSE, null).create();
        holder[0] = d;
        Feel.dialog(d);
        d.show();
    }

    private static void pickBackend(Activity a, List<CloudSaveBackend> choices, String titleId, String gameName, String uid, Runnable changed) {
        String[] labels = new String[choices.size()];
        for (int i = 0; i < choices.size(); i++) labels[i] = choices.get(i).displayName();
        AlertDialog d = new Sheet(a).setTitle(CloudSaveText.DEFAULT_SERVICE).setItems(labels, (dd, w) -> {
            CloudSaveBackend chosen = choices.get(w);
            CloudSaveStore.activeBackendId(a, chosen.id());
            inspectAndShow(a, chosen, choices, titleId, gameName, uid, changed);
        }).setNegativeButton(CloudSaveText.CANCEL, null).create();
        Feel.dialog(d);
        d.show();
    }

    private static void doUpload(Activity a, CloudSaveBackend backend, String titleId, String gameName, String uid,
                                 SaveCloudBridge.LocalInfo local, Runnable changed) {
        AlertDialog wait = new Sheet(a).setMessage(CloudSaveText.UPLOADING).setCancelable(false).show();
        Context app = a.getApplicationContext();
        new Thread(() -> {
            String msg;
            try (dev.peanuts.app.SaveCloudArchive zip = SaveCloudBridge.exportZip(app, uid, titleId, backend.maxSaveBytes(), local)) {
                CloudSaveEntry meta = new CloudSaveEntry(titleId, zip.file.length(), local.modifiedEpochSec, local.sha256,
                        Build.MODEL, local.fileCount, "");
                CloudSaveBackend.Result<Void> r = backend.upload(app, uid, titleId, zip.file, meta);
                if (!r.ok || r.unverifiedUpload) {
                    msg = r.message;
                } else {
                    CloudSaveLedger.recordSync(CloudSaveStore.ledgerFile(app, backend.id(), uid), titleId,
                            new CloudSaveState.LedgerEntry(local.sha256, local.modifiedEpochSec, zip.file.length(),
                                    local.sha256, System.currentTimeMillis(), Build.MODEL));
                    msg = "Uploaded " + gameName + " to " + backend.displayName() + ".";
                }
            } catch (IOException | RuntimeException e) {
                msg = e.getMessage() == null ? "Upload failed." : e.getMessage();
            }
            String finalMsg = msg;
            UI.post(() -> {
                try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                Toasts.makeText(app, finalMsg, Toast.LENGTH_LONG).show();
                if (changed != null) changed.run();
            });
        }, "pn-cloud-up").start();
    }

    private static void doDownload(Activity a, CloudSaveBackend backend, String titleId, String gameName, String uid,
                                   CloudSaveEntry remote, Runnable changed) {
        AlertDialog wait = new Sheet(a).setMessage(CloudSaveText.DOWNLOADING)
                .setNegativeButton(CloudSaveText.CANCEL, null).show();
        Context app = a.getApplicationContext();
        Thread worker = new Thread(() -> {
            String msg;
            try (CloudDownload download = new CloudDownload(app.getCacheDir())) {
                CloudSaveBackend.Result<Void> dl = backend.download(app, uid, titleId, download.file);
                if (!dl.ok) {
                    msg = dl.message;
                } else {
                    if (!beginRestore(a, wait)) return;
                    msg = SaveCloudBridge.importZip(app, uid, titleId, download.file);
                    SaveCloudBridge.LocalInfo after = SaveCloudBridge.inspect(app, uid, titleId);
                    CloudSaveLedger.recordSync(CloudSaveStore.ledgerFile(app, backend.id(), uid), titleId,
                            new CloudSaveState.LedgerEntry(after.sha256, remote.modifiedEpochSec, remote.sizeBytes,
                                    remote.sha256, System.currentTimeMillis(), Build.MODEL));
                }
            } catch (IOException | RuntimeException e) {
                msg = e.getMessage() == null ? "Download failed." : e.getMessage();
            }
            String finalMsg = msg;
            UI.post(() -> {
                if (!wait.isShowing() || a.isFinishing() || a.isDestroyed()) return;
                try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                Toasts.makeText(app, finalMsg, Toast.LENGTH_LONG).show();
                if (changed != null) changed.run();
            });
        }, "pn-cloud-dl");
        wait.setOnCancelListener(d -> worker.interrupt());
        wait.getButton(AlertDialog.BUTTON_NEGATIVE).setOnClickListener(v -> wait.cancel());
        worker.start();
    }

    // Decide on the UI thread so Cancel and Back cannot race the first write to the live save.
    // A provider may consume the interrupt, but the cancelled dialog is already dismissed.
    private static boolean beginRestore(Activity a, AlertDialog wait) throws IOException {
        if (Thread.currentThread().isInterrupted()) throw new java.io.InterruptedIOException();
        FutureTask<Boolean> transition = new FutureTask<>(() -> {
            if (!wait.isShowing() || a.isFinishing() || a.isDestroyed()) return false;
            wait.setCancelable(false);
            wait.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(false);
            Sheet.message(wait, CloudSaveText.RESTORING);
            return true;
        });
        if (!UI.post(transition)) return false;
        try {
            return transition.get();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new java.io.InterruptedIOException();
        } catch (ExecutionException e) {
            throw new IOException("Could not start the restore.", e.getCause());
        }
    }

    private static void doDelete(Activity a, CloudSaveBackend backend, String titleId, String uid, Runnable changed) {
        AlertDialog wait = new Sheet(a).setMessage(CloudSaveText.DELETING).setCancelable(false).show();
        Context app = a.getApplicationContext();
        new Thread(() -> {
            CloudSaveBackend.Result<Void> r = backend.delete(app, uid, titleId);
            String msg;
            if (r.ok) {
                try { CloudSaveLedger.removeEntry(CloudSaveStore.ledgerFile(app, backend.id(), uid), titleId); }
                catch (IOException e) { /* non-fatal */ }
                msg = "Deleted cloud copy.";
            } else {
                msg = r.message;
            }
            UI.post(() -> {
                try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                Toasts.makeText(app, msg, Toast.LENGTH_LONG).show();
                if (changed != null) changed.run();
            });
        }, "pn-cloud-del").start();
    }
}
