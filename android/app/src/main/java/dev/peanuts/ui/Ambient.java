package dev.peanuts.ui;

/**
 * Home's background motion while nobody uses the app. The drifting background (PeanutBackgroundView: Classic's peanuts and the moving themes) and the glass
 * that follows it (Glass.watch) draw a frame many times a second; on Home with nothing happening that kept the app drawing forever. The backgrounds Home
 * gates (MainActivity's and the bottom screen's, PeanutBackgroundView.stopWhenIdle) move while someone uses the app and stand still {@link #IDLE_MS} after
 * the last touch, key, stick or focus change; the next input starts them again where they stopped, not where the clock got to meanwhile ({@link #clock}).
 * Pure Java: the callers pass the time (SystemClock.uptimeMillis), so AmbientJvmTest runs it on the JVM.
 */
public final class Ambient {
    private Ambient() {}

    /** How long the background keeps moving after the last input (ms) */
    public static final long IDLE_MS = 15_000L;

    /** A view that stands still while idle: told when input starts the motion again */
    public interface Sleeper { void wake(); }

    private static final java.util.Set<Sleeper> GATED = java.util.Collections.newSetFromMap(new java.util.WeakHashMap<>());
    private static boolean started;
    private static long last;    // the last input (ms)
    private static long slept;   // how long the motion stood still so far (ms)

    /** s stands still while idle from now on (it asks {@link #awake} before each frame) and is told on the next input */
    public static void gate(Sleeper s, long now) {
        GATED.add(s);
        if (!started) poke(now);
    }

    /** Whether v is a gated view: it draws on the {@link #clock}, the others on the plain clock as before */
    public static boolean gated(Object v) { return v instanceof Sleeper && GATED.contains(v); }

    /** An input (a touch, a key, a stick, the window's focus, Home coming back): the motion goes on, and the gated views start again if it had stopped */
    public static void poke(long now) {
        boolean was = awake(now);
        if (started && !was) slept += Math.max(0L, now - (last + IDLE_MS));
        started = true;
        last = now;
        if (!was) for (Sleeper s : new java.util.ArrayList<>(GATED)) if (s != null) s.wake();
    }

    /** Whether the gated views move: there was an input in the last {@link #IDLE_MS} */
    public static boolean awake(long now) { return started && now - last < IDLE_MS; }

    /** The gated views' clock (ms): now, less the time the motion stood still; while idle it stays at the moment the motion stopped */
    public static long clock(long now) {
        if (!started) return now;
        return (awake(now) ? now : last + IDLE_MS) - slept;
    }

    /** AmbientJvmTest: back to the first state */
    static void reset() { GATED.clear(); started = false; last = 0; slept = 0; }
}
