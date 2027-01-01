package dev.peanuts.ingame;

/** FrameTimes on the JVM (no argument; prints "ok" or throws) */
public final class FrameTimesJvmTest {
    private static void check(int got, int want, String what) { if (got != want) throw new AssertionError(what + ": " + got + ", not " + want); }

    private static float[] from(int first, int n) { float[] v = new float[n]; for (int i = 0; i < n; i++) v[i] = 16 + (first + i) * 0.001f; return v; }

    public static void main(String[] args) {
        check(FrameTimes.fresh(new float[] {16, 16}, 2, new float[] {16, 16, 16}, 3), 1, "steady pace while filling");
        check(FrameTimes.fresh(new float[0], 0, from(0, 5), 5), 5, "the first look");
        check(FrameTimes.fresh(from(0, 5), 5, from(0, 5), 5), 0, "nothing new");
        check(FrameTimes.fresh(from(0, 5), 5, from(0, 7), 7), 2, "while the buffer fills");
        check(FrameTimes.fresh(from(0, 240), 240, from(3, 240), 240), 3, "a full buffer");
        check(FrameTimes.fresh(from(0, 240), 240, from(500, 240), 240), 240, "all of them are new");
        for (float frame : new float[] {8.33f, 16.67f, 33.33f, 50f}) {   // the line runs evenly at each rate, drawn 60 times a second
            double end = 5000, at = 0, now = 0, next = frame;
            for (int i = 0; i < 600; i++) {
                now += 16.67;
                while (next <= now) { end += frame; next += frame; }
                double was = at;
                at = FrameTimes.head(at, end, 16.67f);
                if (at > end) throw new AssertionError("past the newest frame");
                if (i > 120 && Math.abs(at - was - 16.67) > 2.6) throw new AssertionError(frame + " ms: a step of " + (at - was));
            }
        }
        double at = FrameTimes.head(4900, 5000, 16);
        for (int i = 0; i < 100; i++) at = FrameTimes.head(at, 5000, 16);
        if (at > 5000) throw new AssertionError("a paused game's line stands still");
        System.out.println("ok");
    }
}
