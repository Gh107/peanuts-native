package dev.peanuts.app;

import android.app.AlertDialog;
import android.content.Context;
import android.widget.CheckBox;
import android.widget.LinearLayout;

import java.util.function.Consumer;
import java.util.function.IntConsumer;

/**
 * The dynamic resolution as a slider: the lowest render size from 30 % (left) to Off (right, the native size), in Prefs.DRS's steps (index 0 Off .. the last, 20 %).
 * Settings and Game settings pick it in this dialog (Game settings with "Default (Settings: ...)"); the in-game menu has a row of its own (SidePanel)
 */
final class DrsSlider {
    private DrsSlider() {}

    private static int pos(int index) { return Prefs.DRS.length - 1 - index; }   // slider position: 0 = the smallest size
    /** The title with the range appended: "Dynamic resolution: 40% to 100%", "Dynamic resolution: Off (native size)" */
    static String title(int index) { return "Dynamic resolution: " + Prefs.DRS_NAMES[index] + (index == 0 ? " (native size)" : " to 100%"); }

    /** A dialog with the slider; with dfltLabel non-null a switch of that label first ("Default (Settings: 40%)", "Recommended (50%)"; on: set.accept(null)). done after OK */
    static void dialog(Context c, String suffix, int index, String dfltLabel, boolean own, Consumer<Integer> set, Runnable done) {
        dev.peanuts.ui.Sheet.Body box = new dev.peanuts.ui.Sheet.Body(c);
        String[] steps = new String[Prefs.DRS.length];   // in the slider's order: the smallest size first
        for (int v = 0; v < steps.length; v++) steps[v] = Prefs.DRS_NAMES[pos(v)];
        int[] cur = {index};
        AlertDialog[] dlg = new AlertDialog[1];
        LinearLayout slider = dev.peanuts.ui.Sheet.slider(c, null, steps, pos(index), null, null, v -> {
            cur[0] = pos(v);
            if (dlg[0] != null) dev.peanuts.ui.Sheet.title(dlg[0], title(cur[0]) + suffix);
        });
        CheckBox dflt = null;
        if (dfltLabel != null) {
            dflt = new CheckBox(c);
            dflt.setText(dfltLabel);
            dflt.setChecked(!own);
            slider.setAlpha(own ? 1f : 0.4f);
            dflt.setOnCheckedChangeListener((b, on) -> slider.setAlpha(on ? 0.4f : 1f));
            box.group(dflt);
        }
        box.group(slider);
        CheckBox d = dflt;
        dlg[0] = new dev.peanuts.ui.Sheet(c).setTitle(title(index) + suffix).setView(box)
                .setPositiveButton("OK", (x, w) -> { set.accept(d != null && d.isChecked() ? null : cur[0]); done.run(); })
                .setNegativeButton("Cancel", null).show();
    }
}
