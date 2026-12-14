package dev.peanuts.ingame;

import java.util.ArrayList;
import java.util.List;

/**
 * Power's rules without Android (PowerPlanJvmTest): which frame rate caps a profile may use, the cap a profile starts at, and one step of the play-time
 * goal. Caps are frame rates, ascending, 0 = the game's own rate (always last).
 */
final class PowerPlan {
    private PowerPlan() {}

    static final int BATTERY = 0, BALANCED = 1, MAX = 2;

    /** The caps a profile may use, from the ones the game takes now: Battery 20 to 30, Balanced 20 to 40, Max every cap up to 60 and the game's own rate */
    static int[] range(int[] live, int profile) {
        List<Integer> out = new ArrayList<>();
        for (int v : live) {
            if (v == 0) continue;
            if (v < 20 || v > 60) continue;   // under 20 is no game; over 60 stays Performance's own (marked experimental there)
            if (profile == BATTERY && v > 30) continue;
            if (profile == BALANCED && v > 40) continue;
            out.add(v);
        }
        java.util.Collections.sort(out);
        if (profile == MAX) for (int v : live) if (v == 0) { out.add(0); break; }
        int[] r = new int[out.size()];
        for (int i = 0; i < r.length; i++) r[i] = out.get(i);
        return r;
    }

    /** The cap a profile is set to when picked: Battery its lowest, Balanced the nearest to 30, Max its highest (the game's own rate if it takes that); -1 none */
    static int start(int[] r, int profile) {
        if (r.length == 0) return -1;
        return profile == MAX ? r[r.length - 1] : profile == BATTERY ? r[0] : near(r, 30);
    }

    static int near(int[] r, int want) {
        int best = -1;
        for (int v : r) if (v != 0 && (best < 0 || Math.abs(v - want) < Math.abs(best - want))) best = v;
        return best < 0 ? r[0] : best;
    }

    /**
     * One step of the goal: the cap to set now, or -1 to leave it. The budget is the energy left spread over the goal's time left. A session drawing more than
     * 5 % over it goes one cap down; one cap up only when the power, grown with the frame rate, would stay under 95 % of it (so the cap does not swing between
     * two steps every half minute). The game's own rate counts as 60 for that. A cap outside the range goes to the one nearest 30 first. Nothing with under a
     * minute of the goal left, or without a reading.
     */
    static int step(int[] r, int cur, float watts, double whLeft, long leftMs) {
        if (r.length == 0 || Float.isNaN(watts) || watts <= 0 || Double.isNaN(whLeft) || whLeft <= 0 || leftMs <= 60_000) return -1;
        int at = -1;
        for (int i = 0; i < r.length; i++) if (r[i] == cur) at = i;
        if (at < 0) return near(r, 30);
        double budget = whLeft / (leftMs / 3_600_000.0);
        if (watts > budget * 1.05) return at > 0 ? r[at - 1] : -1;
        if (at < r.length - 1 && watts * rate(r[at + 1]) / rate(cur) < budget * 0.95) return r[at + 1];
        return -1;
    }

    private static double rate(int cap) { return cap == 0 ? 60 : cap; }
}
