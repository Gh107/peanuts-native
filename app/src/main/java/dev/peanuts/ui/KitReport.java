package dev.peanuts.ui;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.widget.Toast;

import dev.peanuts.app.BuildConfig;
import dev.peanuts.app.GpuHere;
import dev.peanuts.build.KitRun;
import dev.peanuts.build.KitTestReport;
import dev.peanuts.build.PnkStore;
import dev.peanuts.launch.PlayLedger;
import dev.peanuts.launch.PlayTime;

/** "Report how it runs…" in a game's Help: one question, and the app writes the test report for the game's build kit. The player sends it; the app sends nothing itself */
public final class KitReport {
    private KitReport() {}

    /** peanuts-kits' form for it; the report's text goes into its field "report" */
    private static final String FORM = "https://github.com/davdxpx/peanuts-kits/issues/new?template=8_test_report.yml";

    public static void open(Activity a, String titleId, String name) {
        String[] words = new String[KitTestReport.ANSWERS.length];
        for (int i = 0; i < words.length; i++) words[i] = KitTestReport.ANSWERS[i][0];
        new Sheet(a).setTitle("How does it run?").setItems(words, (d, k) -> {
            Context c = a.getApplicationContext();
            new Thread(() -> {
                String text = text(c, titleId, name, KitTestReport.ANSWERS[k][1]);
                a.runOnUiThread(() -> { if (!a.isFinishing() && !a.isDestroyed()) show(a, name, text); });
            }, "kit-report").start();
        }).setNegativeButton("Cancel", null).show();
    }

    private static String text(Context c, String titleId, String name, String status) {
        LibraryScanner.Title t = KitShelf.titleOf(c, titleId);
        KitRun.Phone me = KitPhone.of(c, titleId);
        PlayLedger.Entry played = PlayTime.of(c, titleId);
        String version = KitShelf.gameVersion(t);
        if (version == null) version = dev.peanuts.app.SiteSend.fileVersion(c, titleId);   // a build the kit does not name yet: the report says which it is
        return KitTestReport.block(name, titleId, GpuHere.device(), me.gpu, KitTestReport.driver(me.driver, GpuHere.label(c, titleId)), version,
                KitTestReport.kitVersion(PnkStore.builtWith(t == null ? null : t.packDir)), BuildConfig.VERSION_NAME, status, played == null ? 0 : played.lastRun,
                new java.text.SimpleDateFormat("yyyy-MM-dd", java.util.Locale.ROOT).format(new java.util.Date(played == null || played.last <= 0 ? System.currentTimeMillis() : played.last)));
    }

    private static void show(Activity a, String name, String text) {
        new Sheet(a).icon("share").setTitle("Your test report").setMessage("It is about your last run. If you changed the driver since then, correct it. The form asks for the log too: Share log… saves it."
                        + (text.contains("status = \"playable\"") ? "" : " Please write under notes what goes wrong.") + "\n\n" + text)
                .setPositiveButton("Open the form", (d, w) -> {
                    copy(a, text);
                    Uri u = Uri.parse(FORM).buildUpon().appendQueryParameter("title", "Test report: " + name).appendQueryParameter("report", text).build();
                    try { a.startActivity(new Intent(Intent.ACTION_VIEW, u)); }
                    catch (android.content.ActivityNotFoundException e) { Toasts.makeText(a, "No browser here. The report is copied.", Toast.LENGTH_LONG).show(); }
                })
                .setNeutralButton("Copy", (d, w) -> { copy(a, text); Toasts.makeText(a, "Copied", Toast.LENGTH_SHORT).show(); })
                .setNegativeButton("Close", null).show();
    }

    private static void copy(Context c, String text) { c.getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("Test report", text)); }
}
