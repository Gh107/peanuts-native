package dev.peanuts.touch;

import java.util.List;

/** TimedButtons on the JVM (no argument; prints "ok" or throws): turbo's rate and release, a macro's steps and pauses to the end, a late tick, two at once. */
public final class TimedButtonsJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static ControlsDoc.Step step(int hold, int pause, String... presses) {
        ControlsDoc.Step s = new ControlsDoc.Step(List.of(presses));
        s.hold = hold; s.pause = pause;
        return s;
    }

    public static void main(String[] args) {
        final long a = 1, b = 2, x = 4;
        // ---- Turbo: 10 a second is 50 ms down, 50 ms up, as long as the finger is there
        ControlsDoc.Control turbo = ControlsDoc.control("a", 0.5f, 0.5f);
        TimedButtons t = new TimedButtons();
        t.press(3, turbo, 0);
        check(t.next() == -1 && t.tick(0) == 0, "a button without a clock is not ours");
        turbo.turbo = 10;
        t.press(3, turbo, 1000);
        check(t.tick(1000) == a && t.next() == 1050 && t.tick(1049) == a, "down at once");
        check(t.tick(1050) == 0 && t.next() == 1100, "up after half of it");
        check(t.tick(1100) == a && t.next() == 1150, "and down again");
        int downs = 0;
        long was = a;
        for (long now = 1150; now < 2100; now = t.next()) { long is = t.tick(now); if ((is & ~was) != 0) downs++; was = is; }
        check(downs == 9, "ten a second: " + downs + " more after the second one");
        t.release(3);
        check(t.tick(2100) == 0 && t.next() == -1, "the finger gone: let go at once");

        // ---- Slower than one a second: 5 in 10 seconds is a tap of 100 ms every 2 seconds
        ControlsDoc.Control slow = ControlsDoc.control("a", 0.5f, 0.5f);
        slow.turbo = 5; slow.turboSeconds = 10;
        t.press(3, slow, 0);
        check(t.tick(0) == a && t.next() == 100 && t.tick(100) == 0 && t.next() == 2000 && t.tick(2000) == a && t.next() == 2100, "a tap every 2 seconds");
        t.release(3);
        check(t.tick(2050) == 0 && t.next() == -1, "a slow turbo let go at once too");

        // ---- Toggle: one tap starts it, the next stops it, no finger between; with turbo, or held
        ControlsDoc.Control auto = ControlsDoc.control("a", 0.5f, 0.5f), hold = ControlsDoc.control("x", 0.5f, 0.5f);
        auto.turbo = 10; auto.toggle = true; hold.toggle = true;
        t.press(3, auto, 0); t.release(3);
        check(t.on(3) && t.toggled() && t.tick(0) == a && t.tick(50) == 0 && t.tick(100) == a, "goes on without the finger");
        t.press(4, hold, 100); t.release(4);
        check(t.tick(100) == (a | x) && t.next() == 150 && t.tick(150) == x, "held beside it");
        t.press(3, auto, 160); t.release(3);
        check(!t.on(3) && t.toggled() && t.tick(160) == x && t.next() == -1 && t.tick(9999999) == x, "the next tap stops it; the held one waits for no clock");
        t.press(4, hold, 200);
        check(t.tick(200) == 0 && !t.toggled(), "and let go at its next tap, at once");
        t.release(4);
        t.press(4, hold, 300); t.clear();
        check(t.tick(300) == 0 && !t.toggled(), "cleared too");

        // ---- A macro: A+B, a pause, X straight into B; it plays to the end without the finger, once
        ControlsDoc.Control macro = ControlsDoc.control("extra1", 0.5f, 0.5f);
        macro.macro = List.of(step(80, 50, "a", "b"), step(30, 0, "x"), step(40, 20, "b"));
        t.press(5, macro, 0);
        check(t.tick(0) == (a | b) && t.next() == 80, "the first step");
        t.release(5);
        check(t.tick(80) == 0 && t.next() == 130, "its pause, the finger gone");
        check(t.tick(130) == x && t.next() == 160, "the second step");
        t.press(5, macro, 140);
        check(t.tick(160) == b && t.next() == 200, "no pause: straight on, and a second press meanwhile does not start it again");
        check(t.tick(200) == 0 && t.next() == 220 && t.tick(220) == 0 && t.next() == -1, "the last pause, then done");
        t.press(5, macro, 300);
        check(t.tick(300) == (a | b), "the next press plays it again");

        // ---- A tick that comes late skips no step: each still lasts its time
        check(t.tick(1000) == 0 && t.next() == 1050 && t.tick(1900) == x && t.next() == 1930, "late: the next part, from now");

        // ---- Two at once are ORed, and clear stops both
        t.press(3, turbo, 1900);
        check(t.tick(1900) == (a | x) && t.next() == 1930, "a turbo beside a macro, the sooner one next");
        t.clear();
        check(t.tick(1901) == 0 && t.next() == -1, "cleared");
        System.out.println("ok");
    }
}
