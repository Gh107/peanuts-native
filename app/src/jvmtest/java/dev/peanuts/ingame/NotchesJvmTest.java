package dev.peanuts.ingame;

/** Notches on the JVM (no argument; prints "ok" or throws) */
public final class NotchesJvmTest {
    private static void check(int got, int want, String what) { if (got != want) throw new AssertionError(what + ": " + got + ", not " + want); }

    public static void main(String[] args) {
        boolean[] can = {true, true, false, true, true, false, false};   // 20, 30, (40), 45, 60, (90), (120)
        check(Notches.step(can, 1, 1), 3, "a step passes over a rate the game does not take");
        check(Notches.step(can, 3, -1), 1, "and back");
        check(Notches.step(can, 4, 1), 4, "nothing further that can be chosen");
        check(Notches.step(can, 0, -1), 0, "the first notch");
        check(Notches.step(can, 6, -1), 4, "off a notch that cannot be chosen now");
        check(Notches.nearest(can, 0), 0, "a touch at the start");
        check(Notches.nearest(can, 1), 4, "a touch at the end: the last that can be chosen");
        check(Notches.nearest(can, 2 / 6f), 1, "between two: the lower one");
        check(Notches.nearest(can, -3), 0, "past the start");
        check(Notches.nearest(new boolean[] {false, false}, 0.5f), -1, "none can be chosen");
        int[] rates = {20, 30, 40, 45, 60, 90, 120};
        check(Notches.nearestValue(rates, 58.7f), 4, "the game's own rate, measured");
        check(Notches.nearestValue(rates, 29.9f), 1, "30");
        check(Notches.nearestValue(new int[0], 60), 0, "no rates");
        System.out.println("ok");
    }
}
