package dev.peanuts.online;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.widget.Toast;

import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

import dev.peanuts.app.BuildConfig;
import dev.peanuts.app.GpuHere;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.Toasts;

/**
 * Compact report helper for untested online providers in {@link OnlineArea}. Opens a three-choice question and
 * pre-fills {@code davdxpx/peanuts-kits}'s existing test report form; the app sends nothing on its own.
 */
final class OnlineReport {
    private OnlineReport() {}

    static void open(Activity a, OnlineProvider provider, String titleId, String name) {
        Sheet.Body box = new Sheet.Body(a);
        box.text(OnlineText.reportOnlineLine(provider.displayName()));
        AlertDialog[] d = new AlertDialog[1];
        for (String[] ans : OnlineReportFormat.ANSWERS) {
            PUi.Setting row = new PUi.Setting(a, "", ans[0], Feel.row(v -> {
                if (d[0] != null) d[0].dismiss();
                String day = new SimpleDateFormat("yyyy-MM-dd", Locale.ROOT).format(new Date());
                String text = OnlineReportFormat.block(name, titleId, provider.id(), provider.displayName(),
                        OnlineStore.installed(a, titleId), BuildConfig.VERSION_NAME, GpuHere.device(), ans[1], day);
                show(a, provider, name, text);
            })).chevron(a);
            box.row(row.view);
        }
        d[0] = PUi.sheet(a, OnlineText.REPORT_ASK, box).icon("share").setNegativeButton(OnlineText.CANCEL, null).create();
        Feel.dialog(d[0]);
        d[0].show();
        if (d[0].getWindow() != null) dev.peanuts.app.PadFocus.watch(d[0].getWindow());
    }

    private static void show(Activity a, OnlineProvider provider, String name, String text) {
        String pName = provider.displayName();
        AlertDialog d = new Sheet(a).icon("share").setTitle(OnlineText.REPORT_TITLE)
                .setMessage(OnlineText.reportHint(pName) + "\n\n" + text)
                .setPositiveButton(OnlineText.REPORT_OPEN, (x, w) -> {
                    copy(a, text);
                    Uri u = Uri.parse(OnlineReportFormat.FORM).buildUpon()
                            .appendQueryParameter("title", "Online test: " + name + " (" + pName + ")")
                            .appendQueryParameter("report", text)
                            .build();
                    try { a.startActivity(new Intent(Intent.ACTION_VIEW, u)); }
                    catch (android.content.ActivityNotFoundException e) { Toasts.makeText(a, OnlineText.REPORT_NO_BROWSER, Toast.LENGTH_LONG).show(); }
                })
                .setNeutralButton(OnlineText.REPORT_COPY, (x, w) -> {
                    copy(a, text);
                    Toasts.makeText(a, OnlineText.REPORT_COPIED, Toast.LENGTH_SHORT).show();
                })
                .setNegativeButton(OnlineText.REPORT_CLOSE, null)
                .create();
        Feel.dialog(d);
        d.show();
        if (d.getWindow() != null) dev.peanuts.app.PadFocus.watch(d.getWindow());
    }

    private static void copy(Context c, String text) {
        ClipboardManager cm = c.getSystemService(ClipboardManager.class);
        if (cm != null) cm.setPrimaryClip(ClipData.newPlainText(OnlineText.REPORT_TITLE, text));
    }
}
