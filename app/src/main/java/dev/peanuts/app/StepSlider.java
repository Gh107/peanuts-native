package dev.peanuts.app;

import android.app.AlertDialog;
import android.content.Context;
import android.widget.CheckBox;
import android.widget.LinearLayout;

import java.util.function.Consumer;
import java.util.function.IntConsumer;

/**
 * A slider over named steps, on DrsSlider's pattern: the title "<label>: <step's name>", optional words under the two ends:
 * Game settings picks it in this dialog with "Default (...)" first. Used by the DLSS stand-in's Motion clarity and Temporal sharpness (DlssTune, GameUpscaler)
 */
final class StepSlider {
    private StepSlider() {}

    static String title(String label, String[] names, int index) { return label + ": " + names[index]; }

    /** A dialog with the slider; with dflt non-null a "Default (...)" switch first (on: set.accept(null)). done after OK */
    static void dialog(Context c, String label, String suffix, String[] names, int index, String left, String right, String dflt, boolean own, Consumer<Integer> set, Runnable done) {
        dev.peanuts.ui.Sheet.Body box = new dev.peanuts.ui.Sheet.Body(c);
        int[] cur = {index};
        AlertDialog[] dlg = new AlertDialog[1];
        LinearLayout slider = dev.peanuts.ui.Sheet.slider(c, null, names, index, left, right, i -> {
            cur[0] = i;
            if (dlg[0] != null) dev.peanuts.ui.Sheet.title(dlg[0], title(label, names, i) + suffix);
        });
        CheckBox def = null;
        if (dflt != null) {
            def = new CheckBox(c);
            def.setText("Default (" + dflt + ")");
            def.setChecked(!own);
            slider.setAlpha(own ? 1f : 0.4f);
            def.setOnCheckedChangeListener((b, on) -> slider.setAlpha(on ? 0.4f : 1f));
            box.group(def);
        }
        box.group(slider);
        CheckBox d = def;
        dlg[0] = new dev.peanuts.ui.Sheet(c).setTitle(title(label, names, index) + suffix).setView(box)
                .setPositiveButton("OK", (x, w) -> { set.accept(d != null && d.isChecked() ? null : cur[0]); done.run(); })
                .setNegativeButton("Cancel", null).show();
    }
}
