package dev.peanuts.companion;

/** ScreenTurn on the JVM (no argument; prints "ok" or throws) */
public final class ScreenTurnJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    public static void main(String[] args) {
        ScreenTurn t = new ScreenTurn();
        check(t.first(), "nothing refused yet");
        check(t.again(true), "Android 17: the start page has the display, the companion asks again");
        check(!t.first(), "the wait is under way: said once in the log");
        t.done();
        check(t.first(), "the companion came up: the next wait starts afresh");
        for (int i = 0; i < ScreenTurn.TRIES; i++) check(t.again(true), "try " + i);
        check(!t.again(true), "a display that takes no window at all: given up");
        check(t.first(), "after giving up, the next show starts afresh");
        check(t.again(true), "one refusal");
        check(!t.again(false), "the display went away, or another fault: no waiting");
        check(t.first(), "and nothing is left of the wait");
        int wait = ScreenTurn.TRIES * ScreenTurn.GAP_MS;
        check(wait >= 1000 && wait <= 5000, "long enough for a closing window, short enough for the page to come back: " + wait);
        check(!ScreenTurn.windowsGo(33) && !ScreenTurn.windowsGo(36), "Android 13 to 16: the windows are hidden and shown again, as before");
        check(ScreenTurn.windowsGo(37) && ScreenTurn.windowsGo(38), "Android 17 and later: closed and made again");
        System.out.println("ok");
    }
}
