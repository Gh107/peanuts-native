package dev.peanuts.ui;

/**
 * The spring a theme's parts can move on (ThemeParts.Feel.SPRING): a damped swing from 0 to 1 that passes its end a little and settles, for the focus
 * scale, a press's way back, things that enter and the gliding focus ring. Plain Java: SpringJvmTest (tests/test_themes.py) checks its ends,
 * how far it overshoots and that it has settled before its time is up.
 */
final class Spring {
    private Spring() {}

    /** How fast the swing dies (higher: less overshoot) and how many half swings fit in the move: about 6 % past the end, then home */
    static final float DAMPING = 5.6f, SWINGS = 2f;

    static float at(float t) { return at(t, DAMPING, SWINGS); }

    static float at(float t, float damping, float swings) {
        if (t <= 0f) return 0f;
        if (t >= 1f) return 1f;
        double w = swings * Math.PI;
        return (float) (1 - Math.exp(-damping * t) * (Math.cos(w * t) + damping / w * Math.sin(w * t)));
    }
}
