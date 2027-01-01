package dev.peanuts.ingame;

/** The live line's clock (LiveCard): which of the newest frame times are new since the last look, and the moment at the line's right edge. No Android in it: checked on the JVM */
public final class FrameTimes {
    private FrameTimes() {}

    private static final int MATCH = 8;
    /** The line shows this long after a frame came (ms), so the next one is there before its place is in sight */
    static final float LATE = 60;

    /** How many of now's n values came after was (both oldest first): the last ones of was are looked for in now. All of them when none is left */
    public static int fresh(float[] was, int wasN, float[] now, int n) {
        int m = Math.min(MATCH, Math.min(wasN, n));
        if (m == 0) return n;
        // Even a run of identical frame times must advance while the buffer grows.
        for (int k = Math.max(0, n - wasN); k + m <= n; k++) {
            int j = 0;
            while (j < m && now[n - k - m + j] == was[wasN - m + j]) j++;
            if (j == m) return k;
        }
        return n;
    }

    /** The line's moment dt ms later: it runs on evenly and is drawn gently to LATE before the newest frame (end), never past it; far behind (the first look, a pause), it is put there */
    public static double head(double at, double end, float dt) {
        double goal = end - LATE;
        if (at < end - 600) return goal;
        at += dt;
        return Math.min(end, at + (goal - at) * Math.min(1, dt / 400));
    }
}
