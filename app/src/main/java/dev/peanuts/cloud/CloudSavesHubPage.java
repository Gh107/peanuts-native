package dev.peanuts.cloud;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.res.Configuration;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

import dev.peanuts.app.R;
import dev.peanuts.app.SaveCloudBridge;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.Toasts;
import dev.peanuts.users.UsersPort;

/**
 * Central Cloud saves hub ({@link LocalPage}) uniting online provider cloud saves (such as Rustendo) and
 * universal non-online sync backends (WebDAV / Nextcloud, Synced folder). Built for gamepad and touch.
 */
public final class CloudSavesHubPage {
    private CloudSavesHubPage() {}

    private static final Handler UI = new Handler(Looper.getMainLooper());

    public static String summaryLine(Context c) {
        String uid = UsersPort.defaultUid(c);
        CloudSaveBackend active = CloudSaveBackends.selected(c, uid);
        if (active == null) return CloudSaveText.NO_BACKEND_LINE;
        return active.displayName() + (CloudSaveStore.autoUpload(c) ? ", auto-upload on" : "");
    }

    public static void open(Activity a, String focusBackendId, String uidOrNull) {
        String uid = uidOrNull == null || uidOrNull.isEmpty() ? UsersPort.defaultUid(a) : uidOrNull;
        LocalPage page = new LocalPage(a, CloudSaveText.TITLE, "", false).secondScreen().themed();
        Configuration cf = a.getResources().getConfiguration();
        boolean wide = cf.screenWidthDp >= 600 && cf.screenWidthDp >= cf.screenHeightDp * 1.25f;
        if (wide) page.width(960);

        LinearLayout container = new LinearLayout(a);
        container.setOrientation(LinearLayout.VERTICAL);
        page.main.addView(container, PUi.fill());

        Runnable[] redraw = new Runnable[1];
        redraw[0] = () -> draw(a, container, uid, redraw[0]);
        draw(a, container, uid, redraw[0]);
        page.show(null);
    }

    /** Opens a strictly provider-scoped Cloud saves view without WebDAV, synced folders, or global sync toggles. */
    public static void openProvider(Activity a, String backendId, String uidOrNull, String userName) {
        String uid = uidOrNull == null || uidOrNull.isEmpty() ? UsersPort.defaultUid(a) : uidOrNull;
        CloudSaveBackend backend = CloudSaveBackends.byId(backendId);
        if (backend == null) { open(a, null, uid); return; }
        LocalPage page = new LocalPage(a, CloudSaveText.TITLE, userName == null ? "" : userName, false).secondScreen().themed();
        Configuration cf = a.getResources().getConfiguration();
        boolean wide = cf.screenWidthDp >= 600 && cf.screenWidthDp >= cf.screenHeightDp * 1.25f;
        if (wide) page.width(960);

        LinearLayout container = new LinearLayout(a);
        container.setOrientation(LinearLayout.VERTICAL);
        page.main.addView(container, PUi.fill());

        Runnable[] redraw = new Runnable[1];
        redraw[0] = () -> drawProvider(a, container, backend, uid, redraw[0]);
        drawProvider(a, container, backend, uid, redraw[0]);
        page.show(null);
    }

    private static void drawProvider(Activity a, LinearLayout container, CloudSaveBackend backend, String uid, Runnable redraw) {
        container.removeAllViews();

        // ---- Provider summary ----
        LinearLayout summary = PUi.card(a);
        LinearLayout head = PUi.row(a);
        TextView tile = PUi.text(a, "", 17, R.color.pn_text, 400);
        tile.setGravity(android.view.Gravity.CENTER);
        tile.setBackground(dev.peanuts.ui.ThemeParts.surface(a, dev.peanuts.ui.ThemeParts.Part.TILE,
                PUi.col(a, R.color.pn_tint), PUi.dp(a, 12), 0, 0));
        tile.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        Icons.tile(tile, "globe");
        head.addView(tile, new LinearLayout.LayoutParams(PUi.dp(a, 42), PUi.dp(a, 42)));
        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(PUi.dp(a, 12), 0, 0, 0);
        words.addView(PUi.text(a, backend.displayName(), 17, R.color.pn_text, 700));
        PUi.add(words, PUi.small(a, backend.subtitle(a, uid)), 2);
        head.addView(words, PUi.weight());
        summary.addView(head, PUi.fill());
        if (backend.configured(a, uid)) {
            PUi.add(summary, PUi.button(a, CloudSaveText.TEST_CONNECTION, PUi.Kind.TONAL, Feel.button(v -> runTest(a, backend, uid))), 12, PUi.wrap());
        }
        PUi.add(container, summary, 4);

        // ---- Provider-only games & saves ----
        PUi.add(container, PUi.section(a, CloudSaveText.SAVED_IN_CLOUD), 18);
        if (!backend.configured(a, uid)) {
            if (backend.needsPermission(a, uid)) {
                PUi.add(container, permissionCard(a, backend, uid, redraw), 6);
            } else {
                LinearLayout card = PUi.card(a);
                card.addView(PUi.small(a, backend.subtitle(a, uid)));
                PUi.add(container, card, 6);
            }
        } else {
            LinearLayout actions = PUi.row(a);
            LinearLayout listBox = new LinearLayout(a);
            listBox.setOrientation(LinearLayout.VERTICAL);
            Button refreshBtn = PUi.button(a, CloudSaveText.CHECK_ALL, PUi.Kind.TONAL, Feel.button(v -> loadSaves(a, backend, uid, listBox, redraw, true)));
            Button uploadAllBtn = PUi.button(a, CloudSaveText.UPLOAD_ALL_NEWER, PUi.Kind.PRIMARY, Feel.button(v -> uploadAllNewer(a, backend, uid, listBox, redraw, true)));
            actions.addView(refreshBtn, PUi.wrap());
            LinearLayout.LayoutParams lp = PUi.wrap();
            lp.leftMargin = PUi.dp(a, 10);
            actions.addView(uploadAllBtn, lp);
            PUi.add(container, actions, 6);
            PUi.add(container, listBox, 10);
            loadSaves(a, backend, uid, listBox, redraw, true);
        }

        // ---- Link to global hub ----
        PUi.add(container, PUi.small(a, CloudSaveText.ALL_SERVICES_NOTE), 18);
        PUi.add(container, PUi.button(a, CloudSaveText.OPEN_ALL_SERVICES, PUi.Kind.TONAL, Feel.button(v -> open(a, null, uid))), 8, PUi.wrap());
    }

    private static void draw(Activity a, LinearLayout container, String uid, Runnable redraw) {
        container.removeAllViews();

        // ---- Backends ----
        PUi.add(container, PUi.section(a, CloudSaveText.BACKENDS), 4);
        LinearLayout backendsCard = PUi.listCard(a);
        for (CloudSaveBackend b : CloudSaveBackends.enabled()) {
            View row = backendRow(a, b, uid, redraw);
            backendsCard.addView(row, PUi.fill());
        }
        PUi.add(container, backendsCard, 6);
        PUi.add(container, PUi.small(a, CloudSaveText.FUTURE_BACKENDS_NOTE), 6);

        // ---- Sync settings ----
        PUi.add(container, PUi.section(a, CloudSaveText.SYNC_SETTINGS), 18);
        LinearLayout settings = PUi.listCard(a);
        List<CloudSaveBackend> cfg = CloudSaveBackends.configured(a, uid);
        CloudSaveBackend active = CloudSaveBackends.selected(a, uid);
        PUi.Setting defRow = new PUi.Setting(a, "", CloudSaveText.DEFAULT_SERVICE, Feel.row(v -> {
            if (cfg.isEmpty()) return;
            String[] labels = new String[cfg.size()];
            for (int i = 0; i < cfg.size(); i++) labels[i] = cfg.get(i).displayName();
            AlertDialog d = new Sheet(a).setTitle(CloudSaveText.DEFAULT_SERVICE).setItems(labels, (dd, w) -> {
                CloudSaveStore.activeBackendId(a, cfg.get(w).id());
                redraw.run();
            }).setNegativeButton(CloudSaveText.CANCEL, null).create();
            Feel.dialog(d);
            d.show();
        })).value(active == null ? CloudSaveText.NOT_CONFIGURED : active.displayName());
        Icons.tile((TextView) defRow.view.getChildAt(0), "saves");
        if (!cfg.isEmpty()) defRow.chevron(a);
        settings.addView(defRow.view, PUi.fill());

        settings.addView(switchRow(a, "save_up", CloudSaveText.AUTO_UPLOAD, CloudSaveText.AUTO_UPLOAD_LINE,
                CloudSaveStore.autoUpload(a), on -> CloudSaveStore.autoUpload(a, on)), PUi.fill());
        settings.addView(switchRow(a, "globe", CloudSaveText.WIFI_ONLY, CloudSaveText.WIFI_ONLY_LINE,
                CloudSaveStore.wifiOnly(a), on -> CloudSaveStore.wifiOnly(a, on)), PUi.fill());
        PUi.add(container, settings, 6);

        // ---- Games & cloud saves list ----
        PUi.add(container, PUi.section(a, CloudSaveText.SAVED_IN_CLOUD), 18);
        if (active == null) {
            LinearLayout card = PUi.card(a);
            card.addView(PUi.small(a, CloudSaveText.NO_BACKEND_LINE));
            PUi.add(container, card, 6);
            return;
        }
        LinearLayout actions = PUi.row(a);
        LinearLayout listBox = new LinearLayout(a);
        listBox.setOrientation(LinearLayout.VERTICAL);
        Button refreshBtn = PUi.button(a, CloudSaveText.CHECK_ALL, PUi.Kind.TONAL, Feel.button(v -> loadSaves(a, active, uid, listBox, redraw, false)));
        Button uploadAllBtn = PUi.button(a, CloudSaveText.UPLOAD_ALL_NEWER, PUi.Kind.PRIMARY, Feel.button(v -> uploadAllNewer(a, active, uid, listBox, redraw, false)));
        actions.addView(refreshBtn, PUi.wrap());
        LinearLayout.LayoutParams lp = PUi.wrap();
        lp.leftMargin = PUi.dp(a, 10);
        actions.addView(uploadAllBtn, lp);
        PUi.add(container, actions, 6);
        PUi.add(container, listBox, 10);
        loadSaves(a, active, uid, listBox, redraw, false);
    }

    private static View backendRow(Activity a, CloudSaveBackend b, String uid, Runnable redraw) {
        String sub = b.subtitle(a, uid);
        PUi.Setting row = new PUi.Setting(a, "", b.displayName(), Feel.row(v -> openBackendConfig(a, b, uid, redraw))).value(sub).chevron(a);
        String icon = WebDavCloudBackend.ID.equals(b.id()) ? "sync"
                : FolderCloudBackend.ID.equals(b.id()) ? "folder_saves" : "globe";
        Icons.tile((TextView) row.view.getChildAt(0), icon);
        return row.view;
    }

    private static void openBackendConfig(Activity a, CloudSaveBackend b, String uid, Runnable redraw) {
        if (WebDavCloudBackend.ID.equals(b.id())) {
            showWebDavSheet(a, b, uid, redraw);
        } else if (FolderCloudBackend.ID.equals(b.id())) {
            showFolderSheet(a, b, uid, redraw);
        } else {
            Sheet.Body body = new Sheet.Body(a);
            body.text(b.displayName() + ": " + b.subtitle(a, uid));
            AlertDialog.Builder builder = PUi.sheet(a, b.displayName(), body)
                    .setNegativeButton(CloudSaveText.CLOSE, null);
            if (b.configured(a, uid)) {
                builder.setPositiveButton(CloudSaveText.TEST_CONNECTION, Feel.confirm((d, w) -> runTest(a, b, uid)));
            } else if (b.needsPermission(a, uid)) {
                builder.setPositiveButton(b.permissionAction(), Feel.confirm((d, w) -> b.requestPermission(a, uid, redraw)));
            }
            AlertDialog d = builder.create();
            Feel.dialog(d);
            d.show();
        }
    }

    private static void showWebDavSheet(Activity a, CloudSaveBackend b, String uid, Runnable redraw) {
        EditText url = new EditText(a);
        url.setSingleLine(true);
        url.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        url.setHint(CloudSaveText.WEBDAV_URL_HINT);
        url.setText(CloudSaveStore.webDavUrl(a));

        EditText prefix = new EditText(a);
        prefix.setSingleLine(true);
        prefix.setHint(CloudSaveText.WEBDAV_PREFIX_HINT);
        prefix.setText(CloudSaveStore.webDavPrefix(a));

        EditText user = new EditText(a);
        user.setSingleLine(true);
        user.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        user.setHint(CloudSaveText.WEBDAV_USER_HINT);

        EditText pass = new EditText(a);
        pass.setSingleLine(true);
        pass.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        pass.setImeOptions(EditorInfo.IME_ACTION_DONE);
        pass.setHint(CloudSaveText.WEBDAV_PASS_HINT);

        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(url, PUi.fill());
        PUi.add(box, prefix, 8, PUi.fill());
        PUi.add(box, user, 8, PUi.fill());
        PUi.add(box, pass, 8, PUi.fill());

        AlertDialog.Builder builder = PUi.sheet(a, CloudSaveText.WEBDAV_TITLE, box)
                .setPositiveButton(CloudSaveText.SAVE, null)
                .setNegativeButton(CloudSaveText.CANCEL, null);
        if (b.configured(a, uid)) {
            builder.setNeutralButton(CloudSaveText.DISCONNECT, Feel.confirm((d, w) -> {
                CloudSaveStore.clearWebDav(a);
                if (WebDavCloudBackend.ID.equals(CloudSaveStore.activeBackendId(a))) CloudSaveStore.activeBackendId(a, "");
                redraw.run();
            }));
        }
        AlertDialog d = builder.create();
        d.setOnShowListener(x -> d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(Feel.button(v -> {
            String u = url.getText().toString().trim();
            if (WebDavCloudClient.validateBaseUrl(u) == null) {
                Feel.refused(a);
                Toasts.makeText(a, CloudSaveText.WEBDAV_URL_BAD, Toast.LENGTH_LONG).show();
                return;
            }
            int len = pass.getText().length();
            char[] pwd = new char[len];
            pass.getText().getChars(0, len, pwd, 0);
            pass.setText("");
            try {
                CloudSaveStore.setWebDavConfig(a, u, prefix.getText().toString(), user.getText().toString(), pwd);
                CloudSaveStore.activeBackendId(a, WebDavCloudBackend.ID);
                Toasts.makeText(a, CloudSaveText.SAVED_SETTINGS, Toast.LENGTH_SHORT).show();
                d.dismiss();
                redraw.run();
                runTest(a, b, uid);
            } catch (IOException e) {
                Toasts.makeText(a, "Could not save WebDAV credentials.", Toast.LENGTH_LONG).show();
            } finally {
                Arrays.fill(pwd, '\0');
            }
        })));
        Feel.dialog(d);
        d.show();
    }

    private static void showFolderSheet(Activity a, CloudSaveBackend b, String uid, Runnable redraw) {
        EditText path = new EditText(a);
        path.setSingleLine(true);
        path.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        path.setHint(CloudSaveText.FOLDER_HINT);
        path.setText(CloudSaveStore.folderPath(a));

        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(path, PUi.fill());
        PUi.add(box, PUi.small(a, CloudSaveText.FOLDER_HELP), 8);

        AlertDialog.Builder builder = PUi.sheet(a, CloudSaveText.FOLDER_TITLE, box)
                .setPositiveButton(CloudSaveText.SAVE, Feel.confirm((d, w) -> {
                    String p = path.getText().toString().trim();
                    CloudSaveStore.folderPath(a, p);
                    if (!p.isEmpty()) CloudSaveStore.activeBackendId(a, FolderCloudBackend.ID);
                    redraw.run();
                    if (!p.isEmpty()) runTest(a, b, uid);
                }))
                .setNegativeButton(CloudSaveText.CANCEL, null);
        if (b.configured(a, uid)) {
            builder.setNeutralButton(CloudSaveText.DISCONNECT, Feel.confirm((d, w) -> {
                CloudSaveStore.folderPath(a, "");
                if (FolderCloudBackend.ID.equals(CloudSaveStore.activeBackendId(a))) CloudSaveStore.activeBackendId(a, "");
                redraw.run();
            }));
        }
        AlertDialog d = builder.create();
        Feel.dialog(d);
        d.show();
    }

    private static void runTest(Activity a, CloudSaveBackend b, String uid) {
        Context app = a.getApplicationContext();
        new Thread(() -> {
            CloudSaveBackend.Result<Void> r = b.testConnection(app, uid);
            UI.post(() -> Toasts.makeText(app, r.ok ? CloudSaveText.CONNECTION_OK : r.message, Toast.LENGTH_LONG).show());
        }, "pn-cloud-test").start();
    }

    private static void loadSaves(Activity a, CloudSaveBackend backend, String uid, LinearLayout listBox, Runnable redraw, boolean providerScoped) {
        listBox.removeAllViews();
        listBox.addView(PUi.small(a, CloudSaveText.CHECKING));
        Context app = a.getApplicationContext();
        new Thread(() -> {
            CloudSaveBackend.Result<List<CloudSaveEntry>> lr = backend.list(app, uid);
            Map<String, CloudSaveEntry> remotes = CloudSaveState.listed(lr.ok, lr.value);
            if (remotes == null) {
                UI.post(() -> {
                    if (a.isFinishing() || a.isDestroyed()) return;
                    listBox.removeAllViews();
                    if (!lr.ok && "MISSING_PERMISSION".equals(lr.errorCode) && !backend.permissionAction().isEmpty()) {
                        listBox.addView(permissionCard(a, backend, uid, redraw), PUi.fill());
                        return;
                    }
                    listBox.addView(PUi.small(a, lr.message.isEmpty() ? CloudSaveText.LIST_FAILED : lr.message));
                });
                return;
            }
            List<SaveCloudBridge.GameInfo> lib = SaveCloudBridge.libraryGames(app);
            Map<String, String> names = new LinkedHashMap<>();
            for (SaveCloudBridge.GameInfo g : lib) names.put(g.titleId, g.name);
            Map<String, CloudSaveState.LedgerEntry> ledger = CloudSaveLedger.load(CloudSaveStore.ledgerFile(app, backend.id(), uid));

            Map<String, String[]> rows = new LinkedHashMap<>(); // tid -> [name, subtitle]
            for (SaveCloudBridge.GameInfo g : lib) {
                SaveCloudBridge.LocalInfo local = SaveCloudBridge.inspect(app, uid, g.titleId);
                CloudSaveEntry rem = remotes.remove(g.titleId);
                if (local.running || local.busy) {
                    rows.put(g.titleId, new String[]{g.name, local.running ? CloudSaveText.GAME_RUNNING : CloudSaveText.SAVE_BUSY});
                    continue;
                }
                if (!local.exists && rem == null) continue;
                CloudSaveState.LocalSnapshot snap = local.exists
                        ? new CloudSaveState.LocalSnapshot(local.sha256, local.sizeBytes, local.fileCount, local.modifiedEpochSec)
                        : null;
                CloudSaveState.Status st = CloudSaveState.compare(snap, rem, ledger.get(g.titleId));
                rows.put(g.titleId, new String[]{g.name, CloudSaveText.statusLabel(st)});
            }
            for (Map.Entry<String, CloudSaveEntry> e : remotes.entrySet()) {
                String tid = e.getKey();
                rows.put(tid, new String[]{names.getOrDefault(tid, tid), CloudSaveText.statusLabel(CloudSaveState.Status.CLOUD_ONLY)});
            }

            UI.post(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                listBox.removeAllViews();
                if (rows.isEmpty()) {
                    listBox.addView(PUi.small(a, CloudSaveText.NO_SAVES_FOUND));
                    return;
                }
                LinearLayout card = PUi.listCard(a);
                for (Map.Entry<String, String[]> e : rows.entrySet()) {
                    String tid = e.getKey();
                    String name = e.getValue()[0];
                    String stLabel = e.getValue()[1];
                    PUi.Setting r = new PUi.Setting(a, "", name, Feel.row(v -> {
                        if (providerScoped) GameCloudSaveSheet.openForBackend(a, backend, tid, name, uid, redraw);
                        else GameCloudSaveSheet.open(a, tid, name, uid, redraw);
                    })).value(stLabel).chevron(a);
                    Icons.tile((TextView) r.view.getChildAt(0), "saves");
                    card.addView(r.view, PUi.fill());
                }
                listBox.addView(card, PUi.fill());
            });
        }, "pn-cloud-list").start();
    }

    private static void uploadAllNewer(Activity a, CloudSaveBackend backend, String uid, LinearLayout listBox, Runnable redraw, boolean providerScoped) {
        if (!backend.has(CloudSaveCapability.UPLOAD)) return;
        AlertDialog wait = new Sheet(a).setMessage(CloudSaveText.UPLOADING).setCancelable(false).show();
        Context app = a.getApplicationContext();
        new Thread(() -> {
            int uploaded = 0, unverified = 0, conflicts = 0, failed = 0;
            CloudSaveBackend.Result<List<CloudSaveEntry>> lr = backend.list(app, uid);
            Map<String, CloudSaveEntry> remotes = CloudSaveState.listed(lr.ok, lr.value);
            if (remotes == null) {
                UI.post(() -> {
                    try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                    Toasts.makeText(app, lr.message.isEmpty() ? CloudSaveText.LIST_FAILED : lr.message, Toast.LENGTH_LONG).show();
                });
                return;
            }
            File ledgerFile = CloudSaveStore.ledgerFile(app, backend.id(), uid);
            Map<String, CloudSaveState.LedgerEntry> ledger = CloudSaveLedger.load(ledgerFile);
            String unreadable = "";
            for (SaveCloudBridge.GameInfo g : SaveCloudBridge.libraryGames(app)) {
                SaveCloudBridge.LocalInfo local = SaveCloudBridge.inspect(app, uid, g.titleId);
                if (!local.exists || local.running || local.busy || local.sha256.isEmpty()) continue;
                CloudSaveState.LocalSnapshot snap = new CloudSaveState.LocalSnapshot(
                        local.sha256, local.sizeBytes, local.fileCount, local.modifiedEpochSec);
                CloudSaveState.Status st = CloudSaveState.compare(snap, remotes.get(g.titleId), ledger.get(g.titleId));
                if (st == CloudSaveState.Status.CONFLICT) { conflicts++; continue; }
                if (st != CloudSaveState.Status.LOCAL_ONLY && st != CloudSaveState.Status.LOCAL_NEWER) continue;
                try (dev.peanuts.app.SaveCloudArchive zip = SaveCloudBridge.exportZip(app, uid, g.titleId, backend.maxSaveBytes(), local)) {
                    CloudSaveEntry meta = new CloudSaveEntry(g.titleId, zip.file.length(), local.modifiedEpochSec, local.sha256, Build.MODEL, local.fileCount, "");
                    CloudSaveBackend.Result<Void> result = CloudUpload.publish(app, backend, uid, remotes.get(g.titleId), zip.file, meta);
                    if (!result.ok) {
                        failed++;
                    } else if (result.unverifiedUpload) {
                        unverified++;
                        uploaded++;
                    } else {
                        CloudSaveLedger.recordSync(ledgerFile, g.titleId, new CloudSaveState.LedgerEntry(
                                local.sha256, local.modifiedEpochSec, zip.file.length(), local.sha256, System.currentTimeMillis(), Build.MODEL));
                        uploaded++;
                    }
                } catch (dev.peanuts.app.SaveCloudArchive.UnreadableBackup e) {
                    unreadable = " " + g.titleId + " - " + e.getMessage();
                    failed++;
                } catch (IOException | RuntimeException e) {
                    failed++;
                }
            }
            String summary = CloudSaveText.uploadSummary(uploaded, unverified, conflicts, failed) + unreadable;
            UI.post(() -> {
                try { wait.dismiss(); } catch (RuntimeException e) { /* gone */ }
                Toasts.makeText(app, summary, Toast.LENGTH_LONG).show();
                loadSaves(a, backend, uid, listBox, redraw, providerScoped);
            });
        }, "pn-cloud-upall").start();
    }

    private static LinearLayout permissionCard(Activity a, CloudSaveBackend backend, String uid, Runnable redraw) {
        LinearLayout card = PUi.card(a);
        card.addView(PUi.text(a, backend.permissionTitle(), 17, R.color.pn_text, 700));
        PUi.add(card, PUi.body(a, backend.permissionMessage()), 6);
        PUi.add(card, PUi.small(a, backend.permissionDetail()), 4);
        Button btn = PUi.button(a, backend.permissionAction(), PUi.Kind.PRIMARY, Feel.button(v ->
                backend.requestPermission(a, uid, redraw)));
        PUi.add(card, btn, 12, PUi.wrap());
        return card;
    }

    private static View switchRow(Activity a, String icon, String title, String subtitle, boolean checked, java.util.function.Consumer<Boolean> onToggle) {
        PUi.Setting s = new PUi.Setting(a, "", title, null).value(subtitle)
                .toggle(a, checked, (b, on) -> { Feel.toggled(b, on); onToggle.accept(on); });
        Icons.tile((TextView) s.view.getChildAt(0), icon);
        s.view.setOnClickListener(Feel.row(v -> s.toggle.toggle()));
        return s.view;
    }
}
