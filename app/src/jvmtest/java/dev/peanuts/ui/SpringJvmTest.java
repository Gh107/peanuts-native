// The theme's spring on the JVM (tests/test_themes.py): its ends, its overshoot, and that it settles; prints "ok <n>" or throws
package dev.peanuts.ui;

public final class SpringJvmTest {
    private static int n;

    private static void check(boolean ok, String what) {
        n++;
        if (!ok) throw new AssertionError(what);
    }

    public static void main(String[] args) {
        check(Spring.at(0f) == 0f && Spring.at(-1f) == 0f, "starts at 0");
        check(Spring.at(1f) == 1f && Spring.at(2f) == 1f, "ends at 1");
        float peak = 0f, peakAt = 0f, prev = 0f;
        boolean rising = true;
        for (int i = 1; i < 1000; i++) {
            float t = i / 1000f, v = Spring.at(t);
            if (v > peak) { peak = v; peakAt = t; }
            if (t < peakAt && v < prev) rising = false;
            prev = v;
        }
        check(rising, "it only rises until its peak");
        check(peak > 1.03f && peak < 1.09f, "it passes its end by 3 to 9 % (" + peak + ")");
        check(peakAt > 0.4f && peakAt < 0.8f, "the peak lies in the middle of the move (" + peakAt + ")");
        for (int i = 900; i < 1000; i++) check(Math.abs(Spring.at(i / 1000f) - 1f) < 0.015f, "settled near its end at " + i / 1000f);
        check(Math.abs(Spring.at(0.999f) - 1f) < 0.01f, "no jump at its end");
        System.out.println("ok " + n);
    }
}
