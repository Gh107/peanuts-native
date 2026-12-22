package dev.peanuts.app;

/** Persistent IDs 0-26 predate the six-bit presentation mask. */
final class LatencyModes {
    private LatencyModes() {}
    static final int ENABLED = 0, PAD = 1, ALL = 2, EARLY = 3, QUEUE = 4, GPU = 5,
            PHASE = 6, INPUT = 7, DEPTH = 8, AUTO = 9, FULL = 10, QUICK = 11, EXTENDED = 12;
    private static final int[] COMPARISONS = {11, 12, 27, 28};
    static final int MAX = 196;

    static int valid(int mode) { return mode >= 0 && mode <= MAX ? mode : 0; }

    static int flags(int mode) {
        if (mode >= 29 && mode <= MAX) return 8 + (mode - 29) % 56;
        if (mode >= 13 && mode <= 26) return 1 + (mode - 13) % 7;
        return mode >= 4 && mode <= 10 ? mode - 3 : 0;
    }

    static int predictor(int mode) {
        if (mode >= 29 && mode <= MAX) return (mode - 29) / 56;
        if (mode == 3 || (mode >= 13 && mode <= 19)) return PAD;
        if (mode == 2 || (mode >= 20 && mode <= 26)) return ALL;
        return 0;
    }

    static boolean checked(int mode, int option) {
        if (option == ENABLED) return valid(mode) != 0;
        if (option == PAD || option == ALL) return predictor(mode) == option;
        if (option >= AUTO) return mode == COMPARISONS[option - AUTO];
        return (flags(mode) & (1 << (option - EARLY))) != 0;
    }

    static int change(int mode, int option, boolean on) {
        mode = valid(mode);
        if (checked(mode, option) == on) return mode;
        if (option == ENABLED) return on ? 1 : 0;
        if (option >= AUTO) return on ? COMPARISONS[option - AUTO] : 1;
        int bits = flags(mode), predictor = predictor(mode);
        if (option == PAD || option == ALL) predictor = on ? option : 0;
        else bits ^= 1 << (option - EARLY);
        if (bits >= 8) return 29 + 56 * predictor + bits - 8;
        if (bits == 0) return predictor == PAD ? 3 : predictor == ALL ? 2 : 1;
        return bits + (predictor == PAD ? 12 : predictor == ALL ? 19 : 3);
    }
}
