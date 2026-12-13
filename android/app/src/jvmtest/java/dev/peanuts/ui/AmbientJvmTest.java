// Ambient on the JVM (tests/test_home_redraw_idle.py); prints "ok <n>" or throws
package dev.peanuts.ui;

public final class AmbientJvmTest {
    private static int n;
    private static final long IDLE = Ambient.IDLE_MS;

    private static void eq(Object want, Object got) {
        n++;
        if (!String.valueOf(want).equals(String.valueOf(got))) throw new AssertionError("\nwant: " + want + "\n got: " + got);
    }

    private static final class View implements Ambient.Sleeper {
        int woken;
        @Override public void wake() { woken++; }
    }

    public static void main(String[] a) {
        Ambient.reset();

        // nothing gated yet: the plain clock, and no motion asked for
        eq(false, Ambient.awake(1000));
        eq(5000, Ambient.clock(5000));

        // Home's background gated at 1 s: it moves at once, on the plain clock
        View home = new View(), bottom = new View();
        Ambient.gate(home, 1000);
        Ambient.gate(bottom, 1000);
        eq(true, Ambient.gated(home));
        eq(false, Ambient.gated(new View()));
        eq(false, Ambient.gated("a view nobody gated"));
        eq(1, home.woken);   // the first gate starts the motion
        eq(true, Ambient.awake(1000 + IDLE - 1));
        eq(1000 + IDLE - 1, Ambient.clock(1000 + IDLE - 1));

        // nobody touches it: it stands still IDLE after the last input, and its clock stays at that moment
        eq(false, Ambient.awake(1000 + IDLE));
        eq(1000 + IDLE, Ambient.clock(1000 + IDLE));
        eq(1000 + IDLE, Ambient.clock(1000 + IDLE + 60_000));

        // inputs while it moves keep it moving and wake nobody (they move already)
        Ambient.reset();
        home = new View(); bottom = new View();
        Ambient.gate(home, 0);
        Ambient.gate(bottom, 0);
        home.woken = 0; bottom.woken = 0;
        for (long t = 5000; t <= 60_000; t += 5000) Ambient.poke(t);
        eq(true, Ambient.awake(60_000 + IDLE - 1));
        eq(0, home.woken + bottom.woken);

        // a minute idle, then a touch: both screens' backgrounds told to start again, and they go on from where they stopped (no jump)
        long stop = 60_000 + IDLE;
        long touch = stop + 60_000;
        eq(false, Ambient.awake(touch - 1));
        long before = Ambient.clock(touch - 1);
        Ambient.poke(touch);
        eq(1, home.woken);
        eq(1, bottom.woken);
        eq(true, Ambient.awake(touch));
        eq(before, Ambient.clock(touch));
        eq(before + 16, Ambient.clock(touch + 16));   // and it runs on at the clock's speed
        eq(stop, before);

        // the second touch while moving: nobody woken again
        Ambient.poke(touch + 100);
        eq(1, home.woken);

        // and it stops again after the next quiet stretch, at the new moment
        eq(false, Ambient.awake(touch + 100 + IDLE));
        eq(touch + 100 + IDLE - 60_000, Ambient.clock(touch + 100 + IDLE + 5000));

        System.out.println("ok " + n);
    }
}
