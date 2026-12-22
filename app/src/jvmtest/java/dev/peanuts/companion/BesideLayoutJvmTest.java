// a test of the fork's own classes (the game and its companion on one screen, #1013); upstream has no dev.peanuts tests
package dev.peanuts.companion;

import java.util.Arrays;

/** BesideLayout on the JVM (no argument; prints "ok" or throws) */
public final class BesideLayoutJvmTest {
    private static void eq(int[] got, int[] want, String what) {
        if (!Arrays.equals(got, want)) throw new AssertionError(what + ": got " + Arrays.toString(got) + ", want " + Arrays.toString(want));
    }

    private static void yes(boolean v, String what) { if (!v) throw new AssertionError(what); }

    private static void sixteenNine(int[] l, String what) {
        yes(Math.abs(l[2] / (double) l[3] - 16.0 / 9.0) < 0.01, what + ": the game's area is 16:9, " + l[2] + "x" + l[3]);
    }

    private static void inside(int[] l, int w, int h, String what) {
        for (int a = 0; a < 8; a += 4)
            yes(l[a] >= 0 && l[a + 1] >= 0 && l[a + 2] > 0 && l[a + 3] >= 0 && l[a] + l[a + 2] <= w && l[a + 1] + l[a + 3] <= h, what + ": inside the window " + Arrays.toString(l));
    }

    public static void main(String[] args) {
        // A phone held sideways (2400x1080): side by side, the two at one height as the Thor's screens, the game centred in the height
        eq(BesideLayout.auto(2400, 1080), new int[] {0, 130, 1458, 820, 1458, 0, 942, 1080}, "phone sideways");
        // The same phone upright: the game on top across the width, the companion's tall area below (a package's canvas_alt page fits there)
        eq(BesideLayout.auto(1080, 2400), new int[] {0, 0, 1080, 608, 0, 608, 1080, 1792}, "phone upright");
        // A book foldable open (2208x1840, near square): stacked leaves both bigger than side by side
        eq(BesideLayout.auto(2208, 1840), BesideLayout.stack(2208, 1840), "foldable open");
        // A 4:3 tablet sideways: side by side
        eq(BesideLayout.auto(2048, 1536), BesideLayout.side(2048, 1536), "4:3 tablet");
        // The Thor's top screen as one screen (1920x1080)
        eq(BesideLayout.auto(1920, 1080), new int[] {0, 212, 1166, 656, 1166, 0, 754, 1080}, "1920x1080");
        for (int[] s : new int[][] {{2400, 1080}, {1080, 2400}, {2208, 1840}, {2048, 1536}, {1920, 1080}, {2560, 1600}, {1600, 2560}}) {
            int[] l = BesideLayout.auto(s[0], s[1]);
            sixteenNine(l, s[0] + "x" + s[1]);
            inside(l, s[0], s[1], s[0] + "x" + s[1]);
            yes(BesideLayout.score(l) > 0, s[0] + "x" + s[1] + ": the companion has room");
        }

        // Swap: the game takes the companion's area with its 16:9, the companion the game's
        int[] side = BesideLayout.auto(2400, 1080), sw = BesideLayout.swap(side);
        eq(sw, new int[] {1458, 275, 942, 530, 0, 130, 1458, 820}, "swap");
        sixteenNine(sw, "swap");
        inside(sw, 2400, 1080, "swap");

        // Move and resize stay in the window; the game keeps 16:9 and at least MIN of the shorter side
        int[] m = BesideLayout.moved(side, 4, 5000, 5000, 2400, 1080);
        eq(Arrays.copyOfRange(m, 4, 8), new int[] {1458, 0, 942, 1080}, "the companion cannot leave the window");
        int[] r = BesideLayout.resized(side, 0, 1000, 300, 2400, 1080);
        sixteenNine(r, "resized game");
        yes(r[3] >= Math.round(1080 * BesideLayout.MIN) - 1, "the game keeps a least size: " + r[3]);
        int[] big = BesideLayout.resized(side, 0, 9999, 9999, 2400, 1080);
        sixteenNine(big, "a game resized past the window");
        inside(big, 2400, 1080, "a game resized past the window");
        int[] c = BesideLayout.resized(side, 4, 2000, 700, 2400, 1080);
        eq(Arrays.copyOfRange(c, 4, 8), new int[] {1458, 0, 542, 700}, "the companion takes any shape");

        // Saved as fractions: the same pixels back, or within one; anything else is no layout
        int[] back = BesideLayout.load(BesideLayout.save(sw, 2400, 1080), 2400, 1080);
        yes(back != null, "a saved layout loads");
        for (int i = 0; i < 8; i++) yes(Math.abs(back[i] - sw[i]) <= 1, "saved and loaded: " + Arrays.toString(back));
        yes(BesideLayout.save(sw, 2400, 1080).indexOf(',') > 0 && !BesideLayout.save(sw, 2400, 1080).contains(" "), "fractions with a dot, comma separated");
        yes(BesideLayout.load(null, 2400, 1080) == null, "nothing saved");
        yes(BesideLayout.load("0.1,0.2", 2400, 1080) == null, "not eight numbers");
        yes(BesideLayout.load("0,0,1.5,1,0,0,1,1", 2400, 1080) == null, "a fraction over 1");
        yes(BesideLayout.load("0,0,0.01,0.01,0,0,1,1", 2400, 1080) == null, "an area too small");
        yes(BesideLayout.load("0,0,x,1,0,0,1,1", 2400, 1080) == null, "not a number");

        // The shape a layout is saved for: 40 dp steps, as TouchControls' layouts
        yes(BesideLayout.shape(2400, 1080, 3f).equals("20x9"), "shape: " + BesideLayout.shape(2400, 1080, 3f));
        yes(!BesideLayout.shape(2400, 1080, 3f).equals(BesideLayout.shape(1080, 2400, 3f)), "turned is another shape");

        // The picture alone, let go near an edge or the middle
        yes(BesideLayout.snap(0.03f) == 0 && BesideLayout.snap(0.97f) == 1 && BesideLayout.snap(0.45f) == 0.5f && BesideLayout.snap(0.3f) == 0.3f, "snap");
        System.out.println("ok");
    }
}
