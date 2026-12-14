// PEANUTS: LaunchPose on the JVM (tests/test_launch_lift.py); prints "ok <n>" or throws
package dev.peanuts.ui;

/**
 * The game start's motion: a Thor-sized Home tile (158 dp at 2.625 px per dp, focused) lifts and grows into the start screen's cover (176 dp, centred), and
 * every moment between is calm: no step, no overshoot, everything at rest at the end.
 */
public final class LaunchPoseJvmTest {
    private static int n;
    private static final float D = 2.625f;

    private static void near(String what, double want, double got, double tol) {
        n++;
        if (Math.abs(want - got) > tol) throw new AssertionError(what + ": want " + want + ", got " + got);
    }

    private static void yes(String what, boolean v) { n++; if (!v) throw new AssertionError(what); }

    public static void main(String[] args) {
        LaunchPose.From f = new LaunchPose.From(18 * D, 112 * D, 158 * D, 1.035f, 16 * D);
        float rs = 176 * D, rx = 255.5f * D, ry = 80 * D, rr = 18 * D;

        // the press: the tile as it shows, focused, in its place; nothing of the start screen yet
        LaunchPose p = LaunchPose.at(0, f, rx, ry, rs, rr, D, false);
        near("size at the press", 158 * D * 1.035, p.size, 0.01);
        near("centre x at the press", (18 + 79) * D, p.x + p.size / 2, 0.01);
        near("centre y at the press", (112 + 79) * D, p.y + p.size / 2, 0.01);
        near("ground at the press", 0, p.ground, 1e-6);
        near("peanut at the press", 0, p.mark, 1e-6);
        near("no cover: the letter tile shows", 1, p.letter, 1e-6);

        // lifted: 108 %, still over its place
        p = LaunchPose.at(LaunchPose.LIFT_MS, f, rx, ry, rs, rr, D, false);
        near("lifted size", 158 * D * LaunchPose.LIFTED, p.size, 0.01);
        near("lifted centre x", (18 + 79) * D, p.x + p.size / 2, 0.01);
        near("lifted corners grow with it", 16 * D * LaunchPose.LIFTED, p.radius, 0.01);

        // at its place when the grow ends; everything at rest from END_MS
        p = LaunchPose.at(LaunchPose.LIFT_MS + LaunchPose.GROW_MS, f, rx, ry, rs, rr, D, false);
        near("rest x", rx, p.x, 0.5);
        near("rest y", ry, p.y, 0.5);
        near("rest size", rs, p.size, 0.5);
        near("rest corners", rr, p.radius, 0.5);
        p = LaunchPose.at(LaunchPose.END_MS, f, rx, ry, rs, rr, D, false);
        yes("done at END_MS", p.done);
        near("peanut in", 1, p.mark, 1e-4);
        near("peanut risen", 0, p.rise, 1e-3);
        near("ground in", 1, p.ground, 1e-6);
        near("height at rest", 6 * D, p.z, 1e-3);
        near("letter tile gone", 0, p.letter, 1e-4);
        p = LaunchPose.at(5000, f, rx, ry, rs, rr, D, false);
        near("long after: rest x", rx, p.x, 1e-3);
        near("long after: rest size", rs, p.size, 1e-3);

        // calm: every 4 ms the cover moves less than a tenth of its side and never grows past where it is going (no overshoot), the size never jumps
        float lastSize = LaunchPose.at(0, f, rx, ry, rs, rr, D, false).size, lastX = LaunchPose.at(0, f, rx, ry, rs, rr, D, false).x;
        float most = Math.max(158 * D * LaunchPose.LIFTED, rs);
        for (long t = 4; t <= LaunchPose.END_MS; t += 4) {
            LaunchPose q = LaunchPose.at(t, f, rx, ry, rs, rr, D, false);
            yes("no overshoot at " + t, q.size <= most + 0.01);
            yes("no step in size at " + t, Math.abs(q.size - lastSize) < rs * 0.1);
            yes("no step in x at " + t, Math.abs(q.x - lastX) < rs * 0.1);
            yes("x goes one way at " + t, t <= LaunchPose.LIFT_MS || q.x + q.size / 2 >= lastX + lastSize / 2 - 0.01);
            yes("ground only comes in at " + t, q.ground >= 0 && q.ground <= 1);
            lastSize = q.size;
            lastX = q.x;
        }

        // the curves: Motion's OUT and IN end where they start and end, and OUT is quick early
        near("OUT(0)", 0, LaunchPose.OUT.at(0), 1e-6);
        near("OUT(1)", 1, LaunchPose.OUT.at(1), 1e-6);
        yes("OUT is quick", LaunchPose.OUT.at(0.25f) > 0.5f);
        yes("IN is slow", LaunchPose.IN.at(0.25f) < 0.15f);

        // reduced motion: nothing moves, it fades in
        p = LaunchPose.at(0, f, rx, ry, rs, rr, D, true);
        near("reduced: at rest x", rx, p.x, 1e-6);
        near("reduced: at rest size", rs, p.size, 1e-6);
        near("reduced: invisible at the start", 0, p.cover, 1e-6);
        p = LaunchPose.at(LaunchPose.GROUND_MS, f, rx, ry, rs, rr, D, true);
        near("reduced: in after the fade", 1, p.cover, 1e-6);
        near("reduced: peanut with it", 1, p.mark, 1e-6);
        near("reduced: no rise", 0, p.rise, 1e-6);
        yes("reduced: done after the fade", p.done);

        System.out.println("ok " + n);
    }
}
