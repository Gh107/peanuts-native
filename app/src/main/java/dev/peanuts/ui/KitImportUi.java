package dev.peanuts.ui;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.util.Locale;

import dev.peanuts.build.Kits;
import dev.peanuts.build.PnkImporter;
import dev.peanuts.build.PnkStore;

/**
 * Use a kit file… (peanuts-docs/development/BUILD-KITS.md): the system's file picker for a `.pnk` kit archive or legacy build/mod kit `.zip`,
 * for a phone without internet. `.pnk` archives are verified natively and shown in {@link PnkCapabilitySheet}; legacy `.zip` kits continue
 * through `Kits.importFile`. The pick comes back through MainActivity.onActivityResult → LibrarySettings.result → {@link #result}.
 */
public final class KitImportUi {
    private KitImportUi() {}

    static final int REQ_KIT = 91;
    static final int REQ_PNK = 96;
    private static Runnable after;   // what a kit that was taken goes on with (the build card's: build the game)
    private static Runnable ended;   // the end of the pick, taken or not (an install that waits for it: ModKitGet)
    private static PendingPnk pendingPnk;

    private static final class PendingPnk {
        final String expectedTitleId;
        final Runnable afterInstalled;

        PendingPnk(String expectedTitleId, Runnable afterInstalled) {
            this.expectedTitleId = expectedTitleId;
            this.afterInstalled = afterInstalled;
        }
    }

    public static void pick(Activity a, Runnable afterTaken) { pick(a, afterTaken, null); }

    static void pick(Activity a, Runnable afterTaken, Runnable atEnd) {
        ended = atEnd;
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, new String[] {"application/zip", "application/x-zip-compressed", "application/octet-stream"});
        try { after = afterTaken; a.startActivityForResult(i, REQ_KIT); }
        catch (android.content.ActivityNotFoundException e) { after = null; Toasts.makeText(a, "This device has no file picker.", Toast.LENGTH_LONG).show(); end(); }
    }

    /** Opens the document picker for a `.pnk` kit file, optionally requiring a specific 16-hex {@code expectedTitleId}. */
    public static void pickPnk(Activity a, String expectedTitleId, Runnable afterInstalled) {
        pendingPnk = new PendingPnk(expectedTitleId, afterInstalled);
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_MIME_TYPES, new String[] {"application/octet-stream", "application/zip", "*/*"});
        try {
            a.startActivityForResult(i, REQ_PNK);
        } catch (android.content.ActivityNotFoundException e) {
            pendingPnk = null;
            Toasts.makeText(a, "This device has no file picker.", Toast.LENGTH_LONG).show();
        }
    }

    private static void end() { Runnable r = ended; ended = null; if (r != null) r.run(); }

    /** LibrarySettings.result: true when the request was this picker's */
    static boolean result(Activity a, int request, int result, Intent data) {
        if (request != REQ_KIT && request != REQ_PNK) return false;
        if (request == REQ_PNK) {
            PendingPnk req = pendingPnk;
            pendingPnk = null;
            if (result != Activity.RESULT_OK || data == null || data.getData() == null) return true;
            Uri u = data.getData();
            String fileName = displayName(a, u);
            if (PnkStore.isRejectedRawProfileName(fileName)) {
                showRawProfileRejected(a, null);
                return true;
            }
            handlePnkImport(
                    a,
                    u,
                    fileName,
                    req != null ? req.expectedTitleId : null,
                    req != null ? req.afterInstalled : null,
                    null);
            return true;
        }
        Runnable then = after;
        after = null;
        if (result != Activity.RESULT_OK || data == null || data.getData() == null) { end(); return true; }
        Uri u = data.getData();
        String file = displayName(a, u);
        if (PnkStore.isRejectedRawProfileName(file)) {
            showRawProfileRejected(a, KitImportUi::end);
            return true;
        }
        if (PnkStore.isPnkFileName(file)) {
            handlePnkImport(a, u, file, null, then, KitImportUi::end);
            return true;
        }
        new Thread(() -> {
            String error = null;
            Kits.Taken taken = null;
            try (InputStream in = a.getContentResolver().openInputStream(u)) {
                if (in == null) throw new IOException("This file could not be opened.");
                taken = Kits.importFile(a, in);
            } catch (IOException | SecurityException e) {
                error = e.getMessage() == null ? "This file could not be read." : e.getMessage();
            } catch (RuntimeException e) {   // a provider's or a broken file's own failure: said, never the end of the app
                error = "This file could not be read.";
            }
            String why = error;
            boolean checked = taken != null && taken.checked;
            Kits.Taken got = taken;
            dev.peanuts.build.ModKits.Kit mod = taken == null ? null : taken.mod;
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) { end(); return; }
                if (why != null) { Feel.refused(a); new Sheet(a).setTitle("Kit file not used").setMessage(why).setPositiveButton("OK", null).setOnDismissListener(d -> end()).show(); return; }
                if (got != null && got.ask != null) { ask(a, got.ask, file, then); return; }   // an unsigned kit: the player's yes first, then (end) the rest
                if (got != null && mod == null) Library.kitsChanged();   // an unsigned kit used, or a checked one that ended it: the cover's mark at once
                if (mod != null) Toasts.makeText(a, "Mod kit " + mod.version + " checked. The game's Mods & Cheats offers it for the mod.", Toast.LENGTH_LONG).show();
                else if (got != null && got.unsigned) Toasts.makeText(a, "Unsigned build kit used. You said yes to this file before.", Toast.LENGTH_LONG).show();
                else if (checked) Toasts.makeText(a, "Build kit checked. Builds of this game use it.", Toast.LENGTH_LONG).show();
                else new Sheet(a).setTitle("Not checked")
                        .setMessage("No release names this build kit, so the app could not check where it comes from. It holds no code and only changes the game's "
                                + "tables, so builds of the game use it, and their card and log say so. Settings › App › Build kits stops using it.")
                        .setPositiveButton("OK", null).show();
                if (then != null) then.run();
                end();
            });
        }, "kit-import").start();
        return true;
    }

    private static void showRawProfileRejected(Activity a, Runnable onDone) {
        Feel.refused(a);
        Sheet s = new Sheet(a).setTitle("Kit file not used")
                .setMessage("Pick a .pnk kit archive. Raw profile.bin files are compiled automatically inside the app.")
                .setPositiveButton("OK", null);
        if (onDone != null) s.setOnDismissListener(d -> onDone.run());
        s.show();
    }

    private static void handlePnkImport(
            Activity a,
            Uri u,
            String fileName,
            String expectedTitleId,
            Runnable afterInstalled,
            Runnable onDone) {
        Context app = a.getApplicationContext();
        new Thread(() -> {
            File staged = new File(PnkStore.stagingDir(app), "import-" + System.nanoTime() + ".pnk");
            try {
                try (InputStream in = a.getContentResolver().openInputStream(u)) {
                    if (in == null) throw new IOException("This file could not be opened.");
                    PnkStore.stageStream(in, staged, PnkStore.MAX_PNK_BYTES);
                }
                PnkImporter importer = new PnkImporter();
                PnkImporter.ProbeResult probe = importer.probeKit(staged);
                if (expectedTitleId != null && !expectedTitleId.isEmpty()
                        && !expectedTitleId.equalsIgnoreCase(probe.titleId)) {
                    PnkStore.deleteQuietly(staged);
                    String expectedUpper = expectedTitleId.toUpperCase(Locale.ROOT);
                    String expectedName = Upstream.profiles().get(expectedUpper);
                    if (expectedName == null) {
                        String[] sg = Library.scannedGame(expectedUpper);
                        if (sg != null && sg.length > 0 && !sg[0].isEmpty()) expectedName = sg[0];
                    }
                    String expectedLabel = expectedName != null && !expectedName.isEmpty()
                            ? expectedName + " (" + expectedUpper + ")" : expectedUpper;
                    a.runOnUiThread(() -> {
                        if (a.isFinishing() || a.isDestroyed()) {
                            if (onDone != null) onDone.run();
                            return;
                        }
                        Feel.refused(a);
                        new Sheet(a).setTitle("Wrong game kit")
                                .setMessage("This kit is for " + probe.name + " (" + probe.titleId
                                        + "), not " + expectedLabel + ".")
                                .setPositiveButton("OK", null)
                                .setOnDismissListener(d -> { if (onDone != null) onDone.run(); })
                                .show();
                    });
                    return;
                }
                File destDir = PnkStore.kitDir(app, probe.titleId);
                PnkImporter.DiffResult diff = null;
                try {
                    diff = importer.diffKitImpact(staged, destDir);
                } catch (PnkImporter.PnkException ignored) {
                    // Diff is advisory; allow install sheet even if prior metadata was unreadable.
                }
                final PnkImporter.DiffResult finalDiff = diff;
                a.runOnUiThread(() -> {
                    if (a.isFinishing() || a.isDestroyed()) {
                        PnkStore.deleteQuietly(staged);
                        if (onDone != null) onDone.run();
                        return;
                    }
                    PnkCapabilitySheet.show(a, importer, staged, destDir, probe, finalDiff, new PnkCapabilitySheet.Callback() {
                        @Override public void onInstalled(PnkImporter.InstallResult res) {
                            new Thread(() -> {
                                try {
                                    PnkStore.recordInstall(app, probe, res);
                                } catch (IOException e) {
                                    android.util.Log.w("peanuts", "PnkStore.recordInstall failed: " + e);
                                } finally {
                                    PnkStore.deleteQuietly(staged);
                                }
                                Upstream.reloadProfiles();
                                a.runOnUiThread(() -> {
                                    if (a.isFinishing() || a.isDestroyed()) {
                                        if (onDone != null) onDone.run();
                                        return;
                                    }
                                    Library.kitsChanged();
                                    Toasts.makeText(a, "Kit installed for " + probe.name, Toast.LENGTH_LONG).show();
                                    Library.rescan(a, () -> {
                                        if (!a.isFinishing() && !a.isDestroyed() && afterInstalled != null) {
                                            afterInstalled.run();
                                        }
                                        if (onDone != null) onDone.run();
                                    });
                                });
                            }, "pnk-finish").start();
                        }

                        @Override public void onFailed(String code, String message) {
                            PnkStore.deleteQuietly(staged);
                            String msg = message != null && !message.isEmpty()
                                    ? message : "This kit file could not be installed.";
                            new Sheet(a).setTitle("Kit file not used")
                                    .setMessage(msg)
                                    .setPositiveButton("OK", null)
                                    .setOnDismissListener(d -> { if (onDone != null) onDone.run(); })
                                    .show();
                        }

                        @Override public void onCancelled() {
                            PnkStore.deleteQuietly(staged);
                            if (onDone != null) onDone.run();
                        }
                    });
                });
            } catch (IOException | PnkImporter.PnkException | RuntimeException e) {
                PnkStore.deleteQuietly(staged);
                String rawMsg = e.getMessage();
                String msg = rawMsg != null && !rawMsg.isEmpty()
                        ? rawMsg : (fileName != null ? fileName + " could not be read as a .pnk kit." : "This file could not be read.");
                a.runOnUiThread(() -> {
                    if (a.isFinishing() || a.isDestroyed()) {
                        if (onDone != null) onDone.run();
                        return;
                    }
                    Feel.refused(a);
                    new Sheet(a).setTitle("Kit file not used")
                            .setMessage(msg)
                            .setPositiveButton("OK", null)
                            .setOnDismissListener(d -> { if (onDone != null) onDone.run(); })
                            .show();
                });
            }
        }, "pnk-probe").start();
    }

    /**
     * Allow unsigned build kits is on and no release names this kit file: the question, naming the file, kit.tsv's version and source, and the game. Yes is
     * remembered for this exact file (its SHA-256, Kits.acceptUnsigned), never for every kit; No drops the file and changes nothing
     */
    private static void ask(Activity a, Kits.Unsigned u, String file, Runnable then) {
        String game = u.adds ? u.name : Upstream.profiles().getOrDefault(u.titleId, u.name);
        StringBuilder m = new StringBuilder();
        m.append("File: ").append(file == null ? "a kit file" : file).append('\n');
        if (!u.version.isEmpty()) m.append("Version: ").append(u.version).append('\n');
        if (!u.source.isEmpty()) m.append("Source: ").append(u.source).append('\n');
        m.append("Game: ").append(game).append(" (").append(u.titleId).append(")\n");
        m.append("SHA-256: ").append(u.sha256, 0, 12).append("…\n\n");
        m.append(u.adds ? "This app version does not include this game. The kit adds it, listed from the next start of the app. "
                : "Builds of this game use this kit instead of the signed one, and may change how it plays. ");
        m.append(KitsUi.UNSIGNED_WARNING);
        android.content.Context app = a.getApplicationContext();
        new Sheet(a).setTitle("Use an unsigned build kit?").setMessage(m)
                .setPositiveButton("Use this kit", (d, w) -> new Thread(() -> {
                    String err = null;
                    try { Kits.acceptUnsigned(app, u.sha256); } catch (IOException e) { err = e.getMessage(); }
                    String said = err;
                    a.runOnUiThread(() -> {
                        if (a.isFinishing() || a.isDestroyed()) { end(); return; }
                        if (said != null) { Feel.refused(a); new Sheet(a).setTitle("Kit file not used").setMessage(said).setPositiveButton("OK", null).setOnDismissListener(x -> end()).show(); return; }
                        Library.kitsChanged();   // the game's cover says Unsigned kit at once
                        Toasts.makeText(a, u.adds ? "Unsigned build kit used. Close and open the app to see " + game + "." : "Unsigned build kit used. Builds of " + game + " use it.", Toast.LENGTH_LONG).show();
                        if (then != null) then.run();
                        end();
                    });
                }, "kit-yes").start())
                .setNegativeButton("Cancel", (d, w) -> { Kits.declineUnsigned(app, u.sha256); end(); })
                .setOnCancelListener(d -> { Kits.declineUnsigned(app, u.sha256); end(); })
                .show();
    }

    /** The picked file's name as the picker shows it, null when the provider gives none */
    private static String displayName(Activity a, Uri u) {
        try (android.database.Cursor c = a.getContentResolver().query(u, new String[] {android.provider.OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            return c != null && c.moveToFirst() ? c.getString(0) : null;
        } catch (RuntimeException e) { return null; }
    }
}
