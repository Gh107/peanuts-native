package dev.peanuts.ingame;

/**
 * The places of a slider with notches ({@link Bars.Notch}), without Android types so the JVM test can run it (NotchesJvmTest): some notches cannot be chosen now
 * (a frame rate the game does not take), a step passes over them and a touch lands on the nearest one that can.
 */
public final class Notches {
    private Notches() {}

    /** One step from at (dir -1 or +1) to the next notch that can be chosen; at itself when there is none that way */
    public static int step(boolean[] can, int at, int dir) {
        for (int i = at + dir; i >= 0 && i < can.length; i += dir) if (can[i]) return i;
        return at;
    }

    /** The notch that can be chosen nearest to a place on the track (0 the first notch, 1 the last), the lower one at a tie; -1 when none can */
    public static int nearest(boolean[] can, float place) {
        float p = Math.max(0, Math.min(1, place)) * (can.length - 1), best = Float.MAX_VALUE;
        int at = -1;
        for (int i = 0; i < can.length; i++) if (can[i] && Math.abs(i - p) < best) { best = Math.abs(i - p); at = i; }
        return at;
    }

    /** The index of the value nearest to v among values (ascending or not); 0 for an empty list */
    public static int nearestValue(int[] values, float v) {
        int at = 0;
        for (int i = 1; i < values.length; i++) if (Math.abs(values[i] - v) < Math.abs(values[at] - v)) at = i;
        return at;
    }
}
