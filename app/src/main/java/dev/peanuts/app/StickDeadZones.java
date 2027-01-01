package dev.peanuts.app;

import android.app.Activity;

import dev.peanuts.controllers.PadSetup;
import dev.peanuts.ingame.Pop;
import dev.peanuts.ui.Sheet;

/** Per-game overrides for the logical sticks, shared by Game settings and the game menu. */
final class StickDeadZones {
    private StickDeadZones() {}

    private static String value(int percent) {
        return percent < 0 ? "Default" : percent + "%";
    }

    static String label(Activity a, String id) {
        int left = Prefs.stickDeadZone(a, id, false), right = Prefs.stickDeadZone(a, id, true);
        return left < 0 && right < 0 ? "Controller defaults" : "Left " + value(left) + ", Right " + value(right);
    }

    static void edit(Activity a, String id, Runnable done) {
        Sheet sheet = Pop.sheet(a, "controller", "Stick dead zones");
        Sheet.Body body = new Sheet.Body(sheet.getContext());
        body.text("Applies to all physical controllers in this game. Increase the dead zone to reduce drift.");
        // The first step inherits the controller setting. The next step is an explicit 0%.
        String[] steps = new String[PadSetup.MAX_DEAD_ZONE_PERCENT + 2];
        for (int i = 0; i < steps.length; i++) steps[i] = value(i - 1);
        int[] percent = {Prefs.stickDeadZone(a, id, false), Prefs.stickDeadZone(a, id, true)};
        Sheet.Slider left = body.group(Sheet.slider(body.getContext(), "Left stick", steps, percent[0] + 1,
                steps[0], steps[steps.length - 1], i -> percent[0] = i - 1));
        Sheet.Slider right = body.group(Sheet.slider(body.getContext(), "Right stick", steps, percent[1] + 1,
                steps[0], steps[steps.length - 1], i -> percent[1] = i - 1));
        // D-pad navigation must reach every step, including 0% next to Default.
        left.bar.setKeyProgressIncrement(1);
        right.bar.setKeyProgressIncrement(1);
        body.note("Default uses each controller’s own dead zone. Set 0% to turn it off.");
        sheet.setView(body).setPositiveButton("Save", (d, w) -> {
            Prefs.stickDeadZones(a, id, percent[0], percent[1]);
            done.run();
        }).setNeutralButton("Reset", (d, w) -> {
            Prefs.stickDeadZones(a, id, -1, -1);
            done.run();
        }).setNegativeButton("Cancel", null);
        Pop.show(a, sheet, 480, left.bar);
    }
}
