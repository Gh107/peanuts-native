package dev.peanuts.app;

import android.app.AlertDialog;
import android.content.Context;

import java.util.Map;

/**
 * CrashHelp's step on the exit notice (ExitWatch): what this phone and this game's settings say, the words, and the button that does the step and starts the game again
 */
final class CrashOffer {
    final String text;
    private final CrashHelp.Step step;
    private final String title, left;   // left: the custom driver SYSTEM leaves

    private CrashOffer(CrashHelp.Step step, String text, String title, String left) { this.step = step; this.text = text; this.title = title; this.left = left; }

    /** The offer for a run's end by its id in the error table, null for none. Reads the installed drivers: off the main thread */
    static CrashOffer find(Context c, String error, Map<String, String> rec) {
        String title = rec.get("title");
        if (error == null || title == null) return null;
        GpuDriver.Info picked = GpuDriver.selected(c, title);
        Map<String, String> f = Prefs.facts(c, Recommend.SYSTEM);
        CrashHelp.Step s = CrashHelp.step(error, rec.get("driver"), picked == null ? null : picked.dir.getName(), Readiness.customDriversFit(f), dev.peanuts.ui.MaliDriver.arm(f),
                ResScale.quarters(c, title) <= 3);
        return s == null ? null : new CrashOffer(s, CrashHelp.text(s, picked == null ? "" : picked.label()), title, picked == null ? null : picked.dir.getName());
    }

    /** The button under the notice's text; close: closes the notice */
    void add(MainActivity a, AlertDialog.Builder b, Runnable close) {
        String label = CrashHelp.button(step);
        if (label == null) return;
        dev.peanuts.ui.Sheet.Body box = new dev.peanuts.ui.Sheet.Body(a);
        box.group(Ui.button(a, label, Ui.Kind.TONAL, v -> { close.run(); act(a); }));
        b.setView(box);
    }

    private void act(MainActivity a) {
        Game g = null;
        for (Game x : Game.load(a)) if (x.titleId.equalsIgnoreCase(title)) g = x;
        if (step == CrashHelp.Step.DRIVER) {
            if (g != null) a.gameSettings(g);
            dev.peanuts.ui.DriverActivity.openForGame(a, title, g == null ? null : g.name);
            return;
        }
        if (step == CrashHelp.Step.SYSTEM) GpuDriver.leave(a, title, left);
        else ResScale.set(a, title, 3);
        if (g != null) a.launch(g);   // else a program started from another card: the setting holds for its next start
    }
}
