package dev.peanuts.companion;

/**
 * Where a game and its companion sit on one screen (CompanionBeside, #1013). Plain Java, so the rules are tested on the JVM (BesideLayoutJvmTest).
 * <p>
 * A layout is int[8] in the window's pixels: the game's area {x, y, w, h}, then the companion's. The game's area has the picture's 16:9 (the present fits
 * the picture into its surface in any case); the companion's area takes what is left, and its page is fitted into it, so a package with a tall page
 * (canvas_alt) gets it in a tall area. A player's own arrangement (Arrange screens) is kept as fractions of the window, per game and screen shape.
 */
final class BesideLayout {
    /** The game's picture, and a companion page as the second screen has it (1240x1080) */
    static final double GAME = 16.0 / 9.0, PAGE = 1240.0 / 1080.0;
    /** No area smaller than this share of the window's shorter side */
    static final double MIN = 0.2;

    private BesideLayout() {}

    /** The layout a game starts with: side by side (the game at the left, as the Thor's two screens) or stacked (the game on top, as a phone held upright),
     *  whichever leaves both bigger: the larger product of the game's area and the area its companion's page fills */
    static int[] auto(int w, int h) {
        int[] side = side(w, h), stack = stack(w, h);
        return score(side) >= score(stack) ? side : stack;
    }

    /** The two at one height, the game at the left and centred in the height, the companion's area the rest of the window to the right */
    static int[] side(int w, int h) {
        int gh = (int) Math.min(h, Math.floor(w / (GAME + PAGE)));
        int gw = (int) Math.round(gh * GAME);
        return new int[] {0, (h - gh) / 2, gw, gh, gw, 0, w - gw, h};
    }

    /** The game on top across the width, the companion's area the rest of the window below it */
    static int[] stack(int w, int h) {
        int gh = (int) Math.min(h, Math.round(w / GAME));
        return new int[] {0, 0, w, gh, 0, gh, w, h - gh};
    }

    /** The game's area times the area of the companion's page once fitted into its own: 0 when either has none */
    static double score(int[] l) {
        double pw = Math.min(l[6], l[7] * PAGE);
        return Math.max(0, (double) l[2] * l[3]) * Math.max(0, pw * (pw / PAGE));
    }

    /** The game's 16:9 inside {x, y, w, h}, centred */
    static int[] fitGame(int x, int y, int w, int h) {
        int gw = (int) Math.min(w, Math.round(h * GAME)), gh = (int) Math.min(h, Math.round(gw / GAME));
        return new int[] {x + (w - gw) / 2, y + (h - gh) / 2, gw, gh};
    }

    /** The two swap places: the game takes the companion's area (its 16:9 in it), the companion the game's */
    static int[] swap(int[] l) {
        int[] g = fitGame(l[4], l[5], l[6], l[7]);
        return new int[] {g[0], g[1], g[2], g[3], l[0], l[1], l[2], l[3]};
    }

    /** One area moved by (dx, dy), kept inside the window. which: 0 the game, 4 the companion */
    static int[] moved(int[] l, int which, int dx, int dy, int w, int h) {
        int[] r = l.clone();
        r[which] = clamp(l[which] + dx, 0, w - l[which + 2]);
        r[which + 1] = clamp(l[which + 1] + dy, 0, h - l[which + 3]);
        return r;
    }

    /** One area's lower right corner moved to (cx, cy): the game keeps 16:9 (its width follows), the companion takes any shape; at least MIN of the shorter side */
    static int[] resized(int[] l, int which, int cx, int cy, int w, int h) {
        int[] r = l.clone();
        int x = l[which], y = l[which + 1], min = (int) Math.round(Math.min(w, h) * MIN);
        int nw = clamp(cx - x, min, w - x), nh = clamp(cy - y, min, h - y);
        if (which == 0) {
            nh = (int) Math.min(nh, Math.round(nw / GAME));
            nw = (int) Math.round(nh * GAME);
            if (nw > w - x) { nw = w - x; nh = (int) Math.round(nw / GAME); }
        }
        r[which + 2] = nw;
        r[which + 3] = nh;
        return r;
    }

    /** A picture's place in its free space (0 to 1) let go near an edge or the middle: there */
    static float snap(float v) {
        for (float t : new float[] {0, 0.5f, 1}) if (Math.abs(v - t) < 0.06f) return t;
        return v;
    }

    /** As fractions of the window, for the player's prefs ("x,y,w,h,x,y,w,h" with four decimals) */
    static String save(int[] l, int w, int h) {
        StringBuilder b = new StringBuilder();
        for (int i = 0; i < 8; i++) {
            if (i > 0) b.append(',');
            b.append(String.format(java.util.Locale.ROOT, "%.4f", l[i] / (double) (i % 2 == 0 ? w : h)));
        }
        return b.toString();
    }

    /** A saved layout in this window's pixels; null when the text is not one (eight fractions, each area at least MIN of the shorter side and inside the window) */
    static int[] load(String s, int w, int h) {
        if (s == null || w <= 0 || h <= 0) return null;
        String[] p = s.split(",");
        if (p.length != 8) return null;
        int[] l = new int[8];
        try {
            for (int i = 0; i < 8; i++) {
                double f = Double.parseDouble(p[i]);
                if (!(f >= 0 && f <= 1)) return null;
                l[i] = (int) Math.round(f * (i % 2 == 0 ? w : h));
            }
        } catch (NumberFormatException e) {
            return null;
        }
        int min = (int) Math.round(Math.min(w, h) * MIN) - 2;
        for (int a = 0; a < 8; a += 4)
            if (l[a + 2] < min || l[a + 3] < min || l[a] + l[a + 2] > w + 1 || l[a + 1] + l[a + 3] > h + 1) return null;
        return l;
    }

    /** The screen's shape, which a saved layout belongs to: its size in steps of 40 dp, as TouchControls keys its own layouts (a fold or a turn is another) */
    static String shape(int w, int h, float density) {
        float d = density > 0 ? density : 1;
        return Math.round(w / d / 40) + "x" + Math.round(h / d / 40);
    }

    private static int clamp(int v, int lo, int hi) { return Math.max(lo, Math.min(Math.max(lo, hi), v)); }
}
