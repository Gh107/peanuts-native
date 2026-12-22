package dev.peanuts.touch;

import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * The on-screen buttons that press on their own clock: turbo (its buttons pressed again and again while a finger is on it) and macro (its steps one after another,
 * once for each press, to the end also when the finger has left); with toggle a tap starts a button (its turbo, or its presses held) and the next one stops it. The view tells which are pressed and let go, asks for the Switch buttons held now (tick) and when
 * that changes next (next), and hands them to the host. Every press and pause lasts at least its time: a tick that comes late (a busy main thread) moves one part
 * on and counts from then, so no step is skipped. Pure Java: checked on the JVM (TimedButtonsJvmTest).
 */
public final class TimedButtons {
    /** One button at work: the part it is in (a step's press is 2k, the pause after it 2k + 1; turbo has the parts 0 and 1) and when that ends */
    private static final class Run {
        final ControlsDoc.Control c;
        int part;
        long due;
        Run(ControlsDoc.Control c) { this.c = c; }
    }

    private final Map<Integer, Run> runs = new LinkedHashMap<>();

    /** A finger came down on button key at now; a macro still playing goes on and does not start again, a toggle that is on stops */
    public void press(int key, ControlsDoc.Control c, long now) {
        if (!c.timed()) return;
        if (runs.containsKey(key)) { if (c.toggle) runs.remove(key); return; }
        Run r = new Run(c);
        r.due = held(c) ? Long.MAX_VALUE : now + length(c, 0);
        runs.put(key, r);
    }

    /** The finger left button key: turbo stops, a macro plays to its end, a toggle stays on */
    public void release(int key) {
        Run r = runs.get(key);
        if (r != null && r.c.macro == null && !r.c.toggle) runs.remove(key);
    }

    /** Whether button key runs now */
    public boolean on(int key) { return runs.containsKey(key); }

    /** Whether a toggle is on: it runs without a finger */
    public boolean toggled() {
        for (Run r : runs.values()) if (r.c.toggle) return true;
        return false;
    }

    /** A toggle without turbo: its presses held until the next tap */
    private static boolean held(ControlsDoc.Control c) { return c.macro == null && c.turbo == 0; }

    /** Everything stops, macros too */
    public void clear() { runs.clear(); }

    /** The Switch buttons held at now (their host bits) */
    public long tick(long now) {
        long bits = 0;
        for (java.util.Iterator<Run> it = runs.values().iterator(); it.hasNext(); ) {
            Run r = it.next();
            if (now >= r.due) {
                int parts = r.c.macro == null ? 2 : 2 * r.c.macro.size();
                do r.part++; while (r.part < parts && length(r.c, r.part) == 0);   // no pause: straight on to the next step
                if (r.part >= parts) {
                    if (r.c.macro != null) { it.remove(); continue; }
                    r.part = 0;
                }
                r.due = now + length(r.c, r.part);
            }
            if (r.part % 2 == 0) bits |= r.c.macro == null ? r.c.bits() : ControlsDoc.bits(r.c.macro.get(r.part / 2).presses);
        }
        return bits;
    }

    /** When what is held changes next, -1 while nothing runs or only held toggles do */
    public long next() {
        long t = -1;
        for (Run r : runs.values()) if (!held(r.c) && (t < 0 || r.due < t)) t = r.due;
        return t;
    }

    /** Turbo's longest press (ms): a slow turbo taps, it does not hold the button down */
    private static final long TAP_MAX = 100;

    private static long length(ControlsDoc.Control c, int part) {
        if (c.macro == null) {
            long period = 1000L * c.turboSeconds / c.turbo, down = Math.min(TAP_MAX, period / 2);
            return part == 0 ? down : period - down;
        }
        List<ControlsDoc.Step> m = c.macro;
        return part % 2 == 0 ? m.get(part / 2).hold : m.get(part / 2).pause;
    }
}
