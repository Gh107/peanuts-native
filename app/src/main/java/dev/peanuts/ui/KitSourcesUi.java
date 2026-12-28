// SPDX-License-Identifier: GPL-3.0-only

package dev.peanuts.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.text.InputType;
import android.widget.Button;
import android.widget.EditText;
import android.widget.TextView;

import java.util.LinkedHashMap;
import java.util.Map;

import dev.peanuts.build.KitSources;

/** The dialogs of Build kits' sources: the repositories the player added, one more, and one less ({@link KitSources}). */
final class KitSourcesUi {
    private KitSourcesUi() {}

    /** changed: runs once a source was added or removed */
    static void open(Activity a, Runnable changed) {
        Context c = a.getApplicationContext();
        new Thread(() -> {
            Map<String, Integer> l = new LinkedHashMap<>();
            for (String s : KitSources.list(c)) l.put(s, KitSources.count(c, s));
            a.runOnUiThread(() -> { if (!a.isFinishing() && !a.isDestroyed()) list(a, l, changed); });
        }, "kit-sources").start();
    }

    private static void list(Activity a, Map<String, Integer> l, Runnable changed) {
        Sheet.Body box = new Sheet.Body(a);
        box.text("The signed kits of peanuts-kits are always looked for. Here you can add a GitHub repository with other kits.");
        AlertDialog[] d = new AlertDialog[1];
        for (Map.Entry<String, Integer> e : l.entrySet()) {
            PUi.Setting s = new PUi.Setting(a, "", e.getKey(), Haptics.on(Haptics.Word.TICK, v -> { d[0].dismiss(); remove(a, e.getKey(), changed); }))
                    .value(games(e.getValue()) + ", not signed. Tap to remove");
            Icons.tile((TextView) s.view.getChildAt(0), "link");
            box.row(s.view);
        }
        d[0] = new Sheet(a).icon("link").setTitle("Kit sources").setView(box).setPositiveButton("Add a source", (x, w) -> add(a, changed)).setNegativeButton("Done", null).show();
    }

    private static String games(int n) { return n == 1 ? "Kit for 1 game" : "Kits for " + n + " games"; }

    private static void add(Activity a, Runnable changed) {
        Context c = a.getApplicationContext();
        Sheet.Body box = new Sheet.Body(a);
        EditText e = new EditText(a);
        e.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        e.setSingleLine(true);
        e.setHint("owner/repository");
        box.group(e);
        box.note("A public GitHub repository, by its name or its address. Its " + KitSources.INDEX + " file says which kits it has.");
        box.note("Nobody from the project checks these kits. The app asks you about each one before it is used.");
        AlertDialog d = new Sheet(a).icon("link").setTitle("Add a kit source").setView(box).setPositiveButton("Add", null).setNegativeButton("Cancel", null).create();
        d.setOnShowListener(x -> {
            Button b = d.getButton(AlertDialog.BUTTON_POSITIVE);
            b.setOnClickListener(v -> {
                String source = KitSources.parse(e.getText().toString());
                if (source == null) { e.setError("Type it as owner/repository"); e.requestFocus(); return; }
                b.setEnabled(false);
                b.setText("Looking…");
                new Thread(() -> {
                    String why = null;
                    int n = 0;
                    try { n = KitSources.add(c, source); }
                    catch (java.io.IOException | RuntimeException x2) {
                        android.util.Log.w("peanuts", "kit source " + source + ": " + x2);
                        why = KitWork.words(x2);
                    }
                    String failed = why;
                    int games = n;
                    a.runOnUiThread(() -> {
                        if (failed == null) KitsUi.kitChanged();
                        if (a.isFinishing() || a.isDestroyed()) return;
                        if (failed == null) {
                            if (d.isShowing()) d.dismiss();
                            Toasts.makeText(a, source + " added. " + games(games) + ".", android.widget.Toast.LENGTH_LONG).show();
                            changed.run();
                        } else if (d.isShowing()) {
                            b.setEnabled(true);
                            b.setText("Add");
                            e.setError(failed);
                            e.requestFocus();
                        }
                    });
                }, "kit-source-add").start();
            });
        });
        d.show();
    }

    private static void remove(Activity a, String source, Runnable changed) {
        Context c = a.getApplicationContext();
        new KitAsk(a, "trash", "Remove this source?", source).say("Its kits are not offered any more. The ones you use already stay.")
                .show("Remove", () -> new Thread(() -> {
                    KitSources.remove(c, source);
                    a.runOnUiThread(() -> { KitsUi.kitChanged(); if (!a.isFinishing() && !a.isDestroyed()) changed.run(); });
                }, "kit-source-remove").start(), null, null, "Cancel", null);
    }
}
