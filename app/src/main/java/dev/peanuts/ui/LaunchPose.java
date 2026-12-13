package dev.peanuts.ui;

/**
 * The game start's one motion: where the cover is, how large, how round and how high, and how far the start screen's ground and marks have come in, at a
 * time since the game was started. Home's layer (LaunchLift) and the start screen in the game's process (StartCover) ask it with the same time
 * (SystemClock.uptimeMillis, the same in every process), so the switch between their windows shows no step, whenever it comes. The cover lifts out of its
 * place (Motion's FOCUS), then grows into the start screen's place (EMPHASIS); the peanut and the name rise in as it settles (ENTER). Under reduced motion
 * nothing moves: everything is at its place and fades in. No Android class: the JVM test drives it (tests/test_launch_lift.py).
 */
final class LaunchPose {
    static final int LIFT_MS = 130, GROW_MS = 320, GROUND_MS = 180, MARK_AT = 330, MARK_MS = 180, LETTER_AT = 270, END_MS = 510;
    /** How far the cover lifts: from the focused tile's 103.5 % to 108 % of its place */
    static final float LIFTED = 1.08f;
    private static final float Z_LOW_DP = 1, Z_HIGH_DP = 12, Z_REST_DP = 6, RISE_DP = 8;

    /** Where the cover starts: its place on screen in px without its own scale, the scale it shows at the start (focused, pressed) and its corner radius */
    static final class From {
        final float x, y, size, scale, radius;
        From(float x, float y, float size, float scale, float radius) { this.x = x; this.y = y; this.size = size; this.scale = scale; this.radius = radius; }
    }

    /** The cover: left, top and side (px, screen), corner radius and height (px), alpha */
    float x, y, size, radius, z, cover;
    /** The ground (Home's layer only), the peanut and the name (alpha, and how far below their place, px), the letter tile of a game without a cover */
    float ground, mark, rise, letter;
    /** The motion is over: everything rests */
    boolean done;

    private LaunchPose() {}

    /** The pose t ms after the start; rest*: the start screen's cover (or, without one, the peanut) as laid out; density: px per dp */
    static LaunchPose at(long t, From f, float restX, float restY, float restSize, float restRadius, float density, boolean reduced) {
        LaunchPose p = new LaunchPose();
        if (reduced) {
            float in = OUT.at(clamp(t / (float) GROUND_MS));
            p.x = restX; p.y = restY; p.size = restSize; p.radius = restRadius; p.z = Z_REST_DP * density;
            p.cover = in; p.ground = in; p.mark = in; p.rise = 0; p.letter = 0;
            p.done = t >= GROUND_MS;
            return p;
        }
        float lift = OUT.at(clamp(t / (float) LIFT_MS));
        float grow = OUT.at(clamp((t - LIFT_MS) / (float) GROW_MS));
        float lifted = f.size * LIFTED;
        float size = t <= LIFT_MS ? f.size * (f.scale + (LIFTED - f.scale) * lift) : lifted + (restSize - lifted) * grow;
        float cx0 = f.x + f.size / 2f, cy0 = f.y + f.size / 2f, cx1 = restX + restSize / 2f, cy1 = restY + restSize / 2f;
        float cx = cx0 + (cx1 - cx0) * grow, cy = cy0 + (cy1 - cy0) * grow;
        p.size = size;
        p.x = cx - size / 2f;
        p.y = cy - size / 2f;
        // the tile's corners grow with its scale while it lifts, then become the start screen's
        p.radius = t <= LIFT_MS ? f.radius * size / f.size : f.radius * LIFTED + (restRadius - f.radius * LIFTED) * grow;
        p.z = (t <= LIFT_MS ? Z_LOW_DP + (Z_HIGH_DP - Z_LOW_DP) * lift : Z_HIGH_DP + (Z_REST_DP - Z_HIGH_DP) * grow) * density;
        p.cover = 1;
        p.ground = IN.at(clamp(t / (float) GROUND_MS));
        p.mark = OUT.at(clamp((t - MARK_AT) / (float) MARK_MS));
        p.rise = RISE_DP * density * (1 - p.mark);
        p.letter = 1 - OUT.at(clamp((t - LETTER_AT) / (float) MARK_MS));
        p.done = t >= END_MS;
        return p;
    }

    private static float clamp(float v) { return v < 0 ? 0 : v > 1 ? 1 : v; }

    /** Motion.OUT and Motion.IN as plain cubic Bezier curves (PathInterpolator's curves), so the JVM can run them */
    static final Curve OUT = new Curve(0.2f, 0f, 0f, 1f), IN = new Curve(0.3f, 0f, 1f, 1f);

    static final class Curve {
        private final float x1, y1, x2, y2;
        Curve(float x1, float y1, float x2, float y2) { this.x1 = x1; this.y1 = y1; this.x2 = x2; this.y2 = y2; }

        private static float bez(float u, float a, float b) { float v = 1 - u; return 3 * v * v * u * a + 3 * v * u * u * b + u * u * u; }

        float at(float x) {
            if (x <= 0) return 0;
            if (x >= 1) return 1;
            float lo = 0, hi = 1, u = x;
            for (int i = 0; i < 28; i++) { u = (lo + hi) / 2; if (bez(u, x1, x2) < x) lo = u; else hi = u; }
            return bez(u, y1, y2);
        }
    }
}
