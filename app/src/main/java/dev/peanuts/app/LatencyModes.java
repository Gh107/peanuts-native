package dev.peanuts.app;

/** Keep the original modes 0-12. Two blocks of seven add prediction to each nonempty V5-V7 mask. */
final class LatencyModes {
    private LatencyModes() {}

    static final int ENABLED = 0, V3 = 1, V4 = 2, EARLY = 3, QUEUE = 4, GPU = 5, AUTO = 6, FULL = 7;
    static final int MAX = 26;

    static int flags(int mode) {
        if (mode >= 13 && mode <= MAX) return 1 + (mode - 13) % 7;
        return mode >= 4 && mode <= 10 ? mode - 3 : 0;
    }

    static boolean checked(int mode, int option) {
        switch (option) {
            case ENABLED: return mode != 0;
            case V3: return mode == 3 || (mode >= 13 && mode < 20);
            case V4: return mode == 2 || mode >= 20;
            case AUTO: return mode == 11;
            case FULL: return mode == 12;
            default: return (flags(mode) & (1 << (option - EARLY))) != 0;
        }
    }

    static int change(int mode, int option, boolean on) {
        if (checked(mode, option) == on) return mode;
        if (option == ENABLED) return on ? 1 : 0;
        if (option == AUTO || option == FULL) return on ? (option == AUTO ? 11 : 12) : 1;
        int bits = flags(mode);
        int predictor = checked(mode, V3) ? V3 : checked(mode, V4) ? V4 : 0;
        if (option == V3 || option == V4) predictor = on ? option : 0;
        else bits ^= 1 << (option - EARLY);
        if (bits == 0) return predictor == V3 ? 3 : predictor == V4 ? 2 : 1;
        return bits + (predictor == V3 ? 12 : predictor == V4 ? 19 : 3);
    }
}
